package main

// End-to-end encryption, the same scheme as apps/mobile-web/src/crypto/crypto.ts
// (see the description there; keep them in step).

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"math/big"
	"regexp"
	"strings"
	"sync"

	"golang.org/x/crypto/chacha20poly1305"
	"golang.org/x/crypto/curve25519"
	"golang.org/x/crypto/hkdf"
)

const (
	ostrichIDAlphabet = "23456789ABCDEFGHJKMNPQRSTUVWXYZ"
	ostrichIDLength   = 20
	messagePrefixV1   = "e1:"
	messagePrefixV2   = "e2:"
	messageAADPrefix  = "ostrich/v2 message"
)

var (
	kdfSalt       = []byte("ostrich/v1")
	privateKeyAAD = []byte("ostrich/v1 private-key")
	chatInfo      = []byte("ostrich/v1 chat")
	safetyInfo    = []byte("ostrich/v1 safety")
	safetyInfoV2  = []byte("ostrich/v2 safety")
	signingInfo   = []byte("ostrich/v1 signing")
	attachmentAAD = []byte("ostrich/v1 attachment")
)

func hkdf32(secret, salt, info []byte) []byte {
	out := make([]byte, 32)

	if _, err := io.ReadFull(hkdf.New(sha256.New, secret, salt, info), out); err != nil {
		panic(err)
	}

	return out
}

func randomBytes(n int) []byte {
	b := make([]byte, n)

	if _, err := rand.Read(b); err != nil {
		panic(err)
	}

	return b
}

// --- OstrichID ---

func generateOstrichID() string {
	var id strings.Builder
	max := big.NewInt(int64(len(ostrichIDAlphabet)))

	for id.Len() < ostrichIDLength {
		n, err := rand.Int(rand.Reader, max)
		if err != nil {
			panic(err)
		}

		id.WriteByte(ostrichIDAlphabet[n.Int64()])
	}

	return id.String()
}

// formatOstrichID groups the ID: "K7QM-3XRA-9TPW-H2DC-M8VN".
func formatOstrichID(id string) string {
	var groups []string

	for i := 0; i < len(id); i += 4 {
		groups = append(groups, id[i:min(i+4, len(id))])
	}

	return strings.Join(groups, "-")
}

// normalizeOstrichID returns the canonical form of a typed ID, or "" if it
// cannot be valid.
func normalizeOstrichID(input string) string {
	id := strings.ToUpper(strings.NewReplacer("-", "", " ", "").Replace(input))

	if len(id) != ostrichIDLength {
		return ""
	}

	for _, r := range id {
		if !strings.ContainsRune(ostrichIDAlphabet, r) {
			return ""
		}
	}

	return id
}

// --- account keys ---

type derivedKeys struct {
	authKey string
	wrapKey []byte
}

func deriveFromOstrichID(normalizedID string) derivedKeys {
	ikm := []byte(normalizedID)

	return derivedKeys{
		authKey: hex.EncodeToString(hkdf32(ikm, kdfSalt, []byte("auth"))),
		wrapKey: hkdf32(ikm, kdfSalt, []byte("key-wrap")),
	}
}

// KeyMaterial is what the server stores for an account.
type KeyMaterial struct {
	AuthKey             string `json:"auth_key"`
	PublicKey           string `json:"public_key"`
	EncryptedPrivateKey string `json:"encrypted_private_key"`
}

// AccountKeys are an account's keys as the server returns them.
type AccountKeys struct {
	PublicKey           string `json:"public_key"`
	EncryptedPrivateKey string `json:"encrypted_private_key"`
}

func createAccountKeys(derived derivedKeys) (KeyMaterial, []byte) {
	privateKey := randomBytes(32)

	return wrapAccountKey(derived, privateKey), privateKey
}

// wrapAccountKey: the account's private key encrypted for storage with
// what an OstrichID derives (a new ID keeps the key pair).
func wrapAccountKey(derived derivedKeys, privateKey []byte) KeyMaterial {
	publicKey, err := curve25519.X25519(privateKey, curve25519.Basepoint)
	if err != nil {
		panic(err)
	}

	aead, err := chacha20poly1305.NewX(derived.wrapKey)
	if err != nil {
		panic(err)
	}

	nonce := randomBytes(chacha20poly1305.NonceSizeX)
	sealed := aead.Seal(nil, nonce, privateKey, privateKeyAAD)

	return KeyMaterial{
		AuthKey:             derived.authKey,
		PublicKey:           base64.StdEncoding.EncodeToString(publicKey),
		EncryptedPrivateKey: base64.StdEncoding.EncodeToString(append(nonce, sealed...)),
	}
}

var errWrongOstrichID = errors.New("wrong OstrichID")

// openPrivateKey decrypts the account's private key; it fails if the
// OstrichID is wrong.
func openPrivateKey(derived derivedKeys, encryptedPrivateKey string) ([]byte, error) {
	data, err := base64.StdEncoding.DecodeString(encryptedPrivateKey)
	if err != nil || len(data) < chacha20poly1305.NonceSizeX {
		return nil, errWrongOstrichID
	}

	aead, err := chacha20poly1305.NewX(derived.wrapKey)
	if err != nil {
		return nil, err
	}

	key, err := aead.Open(nil, data[:chacha20poly1305.NonceSizeX], data[chacha20poly1305.NonceSizeX:], privateKeyAAD)
	if err != nil {
		return nil, errWrongOstrichID
	}

	return key, nil
}

// --- messages ---

var (
	chatKeysMu sync.Mutex
	chatKeys   = map[string][]byte{}
)

// clearChatKeys forgets the cached chat keys (on logout).
func clearChatKeys() {
	chatKeysMu.Lock()
	defer chatKeysMu.Unlock()

	chatKeys = map[string][]byte{}
}

func chatKey(privateKey []byte, peerPublicKey, chatID string) ([]byte, error) {
	cacheKey := hex.EncodeToString(privateKey[:8]) + ":" + chatID + ":" + peerPublicKey

	chatKeysMu.Lock()
	defer chatKeysMu.Unlock()

	if key, ok := chatKeys[cacheKey]; ok {
		return key, nil
	}

	peer, err := base64.StdEncoding.DecodeString(peerPublicKey)
	if err != nil {
		return nil, err
	}

	shared, err := curve25519.X25519(privateKey, peer)
	if err != nil {
		return nil, err
	}

	key := hkdf32(shared, []byte(chatID), chatInfo)
	chatKeys[cacheKey] = key

	return key, nil
}

// messageAAD binds an "e2" message to its chat, sender and id, so the
// server can neither move it to another sender or message nor send it
// again as a new one.
func messageAAD(chatID, senderID, messageID string) []byte {
	return []byte(messageAADPrefix + "\x00" + chatID + "\x00" + senderID + "\x00" + messageID)
}

// newMessageID returns a random UUID (v4) for a new message: the
// encryption is bound to it.
func newMessageID() string {
	b := randomBytes(16)
	b[6] = b[6]&0x0f | 0x40
	b[8] = b[8]&0x3f | 0x80
	h := hex.EncodeToString(b)

	return h[0:8] + "-" + h[8:12] + "-" + h[12:16] + "-" + h[16:20] + "-" + h[20:]
}

// publicKeyOf returns the base64 public key of a private key.
func publicKeyOf(privateKey []byte) (string, error) {
	public, err := curve25519.X25519(privateKey, curve25519.Basepoint)
	if err != nil {
		return "", err
	}

	return base64.StdEncoding.EncodeToString(public), nil
}

// safetyCode returns 40 digits in 8 groups, the same for both members of a
// chat: SHA-256 of the two public keys (in a fixed order), each 4 bytes
// taken mod 100000. If both see the same code, the server has not swapped
// the keys.
func safetyCode(publicKeyA, publicKeyB string) ([]string, error) {
	first, second := publicKeyA, publicKeyB

	if second < first {
		first, second = second, first
	}

	a, err := base64.StdEncoding.DecodeString(first)
	if err != nil {
		return nil, err
	}

	b, err := base64.StdEncoding.DecodeString(second)
	if err != nil {
		return nil, err
	}

	input := append(append(append([]byte{}, safetyInfo...), a...), b...)
	hash := sha256.Sum256(input)
	groups := make([]string, 8)

	for i := range groups {
		groups[i] = fmt.Sprintf("%05d", binary.BigEndian.Uint32(hash[i*4:])%100000)
	}

	return groups, nil
}

// safetyCodeV2 is the same over both keys of each (encryption and
// signing): comparing it also shows that no signing key was swapped.
func safetyCodeV2(publicKeyA, signingKeyA, publicKeyB, signingKeyB string) ([]string, error) {
	keys := []string{publicKeyA, signingKeyA, publicKeyB, signingKeyB}

	if publicKeyB < publicKeyA {
		keys = []string{publicKeyB, signingKeyB, publicKeyA, signingKeyA}
	}

	input := append([]byte{}, safetyInfoV2...)

	for _, key := range keys {
		raw, err := base64.StdEncoding.DecodeString(key)
		if err != nil {
			return nil, err
		}

		input = append(input, raw...)
	}

	hash := sha256.Sum256(input)
	groups := make([]string, 8)

	for i := range groups {
		groups[i] = fmt.Sprintf("%05d", binary.BigEndian.Uint32(hash[i*4:])%100000)
	}

	return groups, nil
}

// --- signing ---

// The account's Ed25519 key, made from its private key (so every device has
// it): it signs the changes to a group's members (group_chain.go).
func signingKeyPair(privateKey []byte) ed25519.PrivateKey {
	return ed25519.NewKeyFromSeed(hkdf32(privateKey, nil, signingInfo))
}

// signingKeyOf is base64 of the account's signing public key.
func signingKeyOf(privateKey []byte) string {
	return base64.StdEncoding.EncodeToString(signingKeyPair(privateKey).Public().(ed25519.PublicKey))
}

func signWith(privateKey, data []byte) string {
	return base64.StdEncoding.EncodeToString(ed25519.Sign(signingKeyPair(privateKey), data))
}

func signatureValid(signingKey string, data []byte, signature string) bool {
	key, err := base64.StdEncoding.DecodeString(signingKey)
	sig, err2 := base64.StdEncoding.DecodeString(signature)

	return err == nil && err2 == nil && len(key) == ed25519.PublicKeySize && ed25519.Verify(key, data, sig)
}

var errNoPeerKey = errors.New("the other user has not set up encryption yet (they need to open the updated Ostrich once)")

// encryptMessage encrypts a message as "e2"; messageID is a new id
// (newMessageID) or, for an edit, the message's own.
func encryptMessage(text, messageID, senderID string, privateKey []byte, peerPublicKey, chatID string) (string, error) {
	if peerPublicKey == "" {
		return "", errNoPeerKey
	}

	key, err := chatKey(privateKey, peerPublicKey, chatID)
	if err != nil {
		return "", err
	}

	aead, err := chacha20poly1305.NewX(key)
	if err != nil {
		return "", err
	}

	nonce := randomBytes(chacha20poly1305.NonceSizeX)
	sealed := aead.Seal(nil, nonce, []byte(text), messageAAD(chatID, senderID, messageID))

	return messagePrefixV2 + base64.StdEncoding.EncodeToString(append(nonce, sealed...)), nil
}

type decryptStatus int

const (
	decryptOK decryptStatus = iota
	// Not encrypted at all: from before end-to-end encryption, or put
	// there by the server.
	decryptPlain
	decryptFailed
)

const unreadableMessage = "[can't decrypt this message]"

// decrypt decrypts a message of the chat with the signed-in user's key
// (or the group's).
func (m model) decrypt(chat Chat, messageID, senderID, content string) (string, decryptStatus) {
	var privateKey []byte

	if m.user != nil {
		privateKey = m.user.PrivateKey
	}

	if chat.Type == "group" {
		if strings.HasPrefix(content, prefixGroup) {
			return decryptGroupMessage(content, messageID, senderID,
				func(epoch int) []byte { return m.groupKeyOf(chat.ID, epoch) }, chat.ID)
		}

		return decryptMessage(content, messageID, senderID, nil, "", chat.ID)
	}

	return decryptMessage(content, messageID, senderID, privateKey, chat.PublicKey, chat.ID)
}

// encryptFor encrypts a message for a chat: with the group's current key,
// or for the other member.
func (m model) encryptFor(chat Chat, text, messageID string) (string, error) {
	if chat.Type == "group" {
		key := m.groupKeyOf(chat.ID, chat.KeyEpoch)
		if key == nil {
			return "", errGroupKeyMissing
		}

		return encryptGroupMessage(text, messageID, m.user.User.ID, key, chat.KeyEpoch, chat.ID), nil
	}

	return encryptMessage(text, messageID, m.user.User.ID, m.user.PrivateKey, chat.PublicKey, chat.ID)
}

// textOf is the decrypted text for previews and quotes; text that is not
// encrypted is marked.
func (m model) textOf(chat Chat, messageID, senderID, content string) string {
	shown := m.show(chat, messageID, senderID, content)

	if shown.status == decryptPlain {
		return "[not encrypted] " + shown.text
	}

	// A message with only files says what they are.
	if strings.TrimSpace(plainText(shown.text)) == "" && len(shown.attachments) > 0 {
		return attachmentsLabel(shown.attachments)
	}

	return shown.text
}

// --- logging in with a QR code ---

// The other end of linking a device (apps/mobile-web/src/crypto/crypto.ts,
// sealForLink): a logged-in app scans this terminal's QR code and sends
// the account's private key sealed for the one-time key in it.
const linkInfo = "ostrich/v1 device link"

// newLinkKeys is the one-time key pair whose public key goes in the QR code.
func newLinkKeys() (private []byte, public string) {
	private = randomBytes(curve25519.ScalarSize)
	public, err := publicKeyOf(private)
	if err != nil {
		panic(err)
	}

	return private, public
}

// openLinkSeal returns the account's private key; an error if it was not
// sealed for this terminal.
func openLinkSeal(linkPrivate []byte, sealerPublic, sealed, linkID string) ([]byte, error) {
	sealer, err := base64.StdEncoding.DecodeString(sealerPublic)
	if err != nil {
		return nil, errors.New("invalid key")
	}

	data, err := base64.StdEncoding.DecodeString(sealed)
	if err != nil || len(data) < chacha20poly1305.NonceSizeX {
		return nil, errors.New("invalid key")
	}

	shared, err := curve25519.X25519(linkPrivate, sealer)
	if err != nil {
		return nil, err
	}

	aead, err := chacha20poly1305.NewX(hkdf32(shared, []byte(linkID), []byte(linkInfo)))
	if err != nil {
		return nil, err
	}

	aad := []byte(linkInfo + "\x00" + linkID)

	return aead.Open(nil, data[:chacha20poly1305.NonceSizeX], data[chacha20poly1305.NonceSizeX:], aad)
}

// isLegacyMessage tells an "e1" message (older clients): it is bound to the
// chat only, so the server could have moved it to another sender or sent
// it again.
func isLegacyMessage(content string) bool {
	return strings.HasPrefix(content, messagePrefixV1)
}

// decryptMessage returns the text of an "e2" or "e1" message, or plain
// text as it is (decryptPlain).
func decryptMessage(content, messageID, senderID string, privateKey []byte, peerPublicKey, chatID string) (string, decryptStatus) {
	var aad []byte

	switch {
	case strings.HasPrefix(content, messagePrefixV2):
		aad = messageAAD(chatID, senderID, messageID)
	case strings.HasPrefix(content, messagePrefixV1):
		aad = []byte(chatID)
	default:
		return content, decryptPlain
	}

	if privateKey == nil || peerPublicKey == "" {
		return unreadableMessage, decryptFailed
	}

	// Both prefixes have the same length.
	data, err := base64.StdEncoding.DecodeString(content[len(messagePrefixV2):])
	if err != nil || len(data) < chacha20poly1305.NonceSizeX {
		return unreadableMessage, decryptFailed
	}

	key, err := chatKey(privateKey, peerPublicKey, chatID)
	if err != nil {
		return unreadableMessage, decryptFailed
	}

	aead, err := chacha20poly1305.NewX(key)
	if err != nil {
		return unreadableMessage, decryptFailed
	}

	plain, err := aead.Open(nil, data[:chacha20poly1305.NonceSizeX], data[chacha20poly1305.NonceSizeX:], aad)
	if err != nil {
		return unreadableMessage, decryptFailed
	}

	return string(plain), decryptOK
}

// --- attachments ---

// encryptAttachment encrypts a file with a new key: the sealed bytes to
// upload and the key (base64) for the message.
func encryptAttachment(data []byte) (key string, sealed []byte) {
	fileKey := randomBytes(chacha20poly1305.KeySize)

	aead, err := chacha20poly1305.NewX(fileKey)
	if err != nil {
		panic(err)
	}

	nonce := randomBytes(chacha20poly1305.NonceSizeX)

	return base64.StdEncoding.EncodeToString(fileKey), aead.Seal(nonce, nonce, data, attachmentAAD)
}

var errBadAttachment = errors.New("the file cannot be decrypted")

// errChangedAttachment: a downloaded file is not the one its message names.
var errChangedAttachment = errors.New("this file is not the one that was sent, so it was not opened")

// attachmentHash is hex(SHA-256) of an encrypted file exactly as uploaded,
// the same as the app's; the message carries it next to the key.
func attachmentHash(sealed []byte) string {
	sum := sha256.Sum256(sealed)

	return hex.EncodeToString(sum[:])
}

var attachmentHashRE = regexp.MustCompile(`^[0-9a-f]{64}$`)

// openAttachment checks a downloaded file against the hash its message
// carries (none in older messages), then decrypts it.
func openAttachment(sealed []byte, key, hash string) ([]byte, error) {
	if hash != "" && attachmentHash(sealed) != hash {
		return nil, errChangedAttachment
	}

	return decryptAttachment(sealed, key)
}

// decryptAttachment decrypts a downloaded file.
func decryptAttachment(sealed []byte, key string) ([]byte, error) {
	fileKey, err := base64.StdEncoding.DecodeString(key)
	if err != nil || len(sealed) < chacha20poly1305.NonceSizeX {
		return nil, errBadAttachment
	}

	aead, err := chacha20poly1305.NewX(fileKey)
	if err != nil {
		return nil, errBadAttachment
	}

	plain, err := aead.Open(nil, sealed[:chacha20poly1305.NonceSizeX], sealed[chacha20poly1305.NonceSizeX:], attachmentAAD)
	if err != nil {
		return nil, errBadAttachment
	}

	return plain, nil
}
