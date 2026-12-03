package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

// The keys each contact had when this computer first saw them, by the
// contact's user ID: "public", or "public signing" once their app has a
// signing key (as the app keeps them, known-keys.ts); one file per account
// in the user's config directory (e.g. ~/.config/ostrich/known-keys-<id>.json).
// A different key later means the contact set up a new account key, or the
// server is swapping keys to read the chat or to sign group changes as them:
// the CLI then asks to compare the safety code.

var userIDRE = regexp.MustCompile(`^[0-9a-f-]{36}$`)

func knownKeysPath(ownID string) (string, bool) {
	dir, err := os.UserConfigDir()

	// The ID comes from the server: never let it name another file.
	if err != nil || !userIDRE.MatchString(ownID) {
		return "", false
	}

	return filepath.Join(dir, "ostrich", "known-keys-"+ownID+".json"), true
}

// loadKnownKeys returns the remembered keys; empty if there are none or
// the file cannot be read.
func loadKnownKeys(ownID string) map[string]string {
	keys := map[string]string{}

	path, ok := knownKeysPath(ownID)
	if !ok {
		return keys
	}

	data, err := os.ReadFile(path)
	if err == nil {
		_ = json.Unmarshal(data, &keys)
	}

	return keys
}

// saveKnownKeys writes the keys, readable only by the user. Errors are
// ignored: the check then starts over next time.
func saveKnownKeys(ownID string, keys map[string]string) {
	path, ok := knownKeysPath(ownID)
	if !ok {
		return
	}

	data, err := json.Marshal(keys)
	if err != nil || os.MkdirAll(filepath.Dir(path), 0o700) != nil {
		return
	}

	// Written next to the file and renamed, so it is never half written.
	tmp := path + ".tmp"

	if os.WriteFile(tmp, data, 0o600) == nil {
		_ = os.Rename(tmp, path)
	}
}

func knownEntry(publicKey, signingKey string) string {
	if signingKey == "" {
		return publicKey
	}

	return publicKey + " " + signingKey
}

// knownPublic is the public key of a remembered entry.
func knownPublic(entry string) string {
	public, _, _ := strings.Cut(entry, " ")
	return public
}

// keyChangedFrom: a key differs from the remembered entry (a signing key
// counts once both are known).
func keyChangedFrom(entry, publicKey, signingKey string) bool {
	public, signing, _ := strings.Cut(entry, " ")

	return public != publicKey || (signingKey != "" && signing != "" && signing != signingKey)
}

// peerKeyChanged: the user's keys differ from those this computer knows.
func peerKeyChanged(known map[string]string, userID, publicKey, signingKey string) bool {
	entry, ok := known[userID]

	return ok && keyChangedFrom(entry, publicKey, signingKey)
}

// rememberKeys keeps keys seen for the first time, and a signing key that
// comes later; reports whether anything was added.
func rememberKeys(known map[string]string, userID, publicKey, signingKey string) bool {
	entry, ok := known[userID]

	if ok && (keyChangedFrom(entry, publicKey, signingKey) || signingKey == "" || strings.Contains(entry, " ")) {
		return false
	}

	known[userID] = knownEntry(publicKey, signingKey)

	return true
}

// copyKnown is a copy of the known keys, for work in the background.
func (m model) copyKnown() map[string]string {
	known := make(map[string]string, len(m.knownKeys))

	for id, entry := range m.knownKeys {
		known[id] = entry
	}

	return known
}

// checkPeerKeys remembers the keys of chats seen for the first time and
// marks the users whose key differs from the remembered one.
func (m *model) checkPeerKeys() {
	if m.user == nil {
		return
	}

	changed := map[string]bool{}
	added := false

	for _, chat := range m.chats {
		if chat.PublicKey == "" {
			continue
		}

		if peerKeyChanged(m.knownKeys, chat.UserID, chat.PublicKey, chat.SigningKey) {
			changed[chat.UserID] = true
		} else if rememberKeys(m.knownKeys, chat.UserID, chat.PublicKey, chat.SigningKey) {
			added = true
		}
	}

	m.keyChanged = changed

	if added {
		saveKnownKeys(m.user.User.ID, m.knownKeys)
	}
}
