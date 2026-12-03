package main

import (
	"cmp"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"slices"
	"strings"

	tea "github.com/charmbracelet/bubbletea"
)

// Groups, the same as the app's (apps/mobile-web/src/features/groups/groups.ts): a key per
// epoch wrapped for each member (group_crypto.go), the name and photo
// encrypted with it, the messages the server writes about the group, and
// the changes members make.

const maxGroupMembers = 50

// The user's chat with themselves.
const savedTitle = "Saved messages"

// resetGroups forgets the groups' keys (new session, logging out).
func (m *model) resetGroups() {
	m.groupKeys = map[string]map[int][]byte{}
	m.groupKeysLoading = map[string]bool{}
	m.groupDistrusted = map[string]bool{}
	m.groupChains = map[string]chainInfo{}
	m.startChecked = map[string]bool{}
	m.members = nil
}

// --- API ---

// foundUser is a user found by @username, with their public key.
type foundUser struct {
	ID          string `json:"id"`
	Username    string `json:"username"`
	PublicKey   string `json:"public_key"`
	SigningKey  string `json:"signing_key"`
	IsDeveloper bool   `json:"is_developer"`
}

type groupMember struct {
	foundUser
	Role     string `json:"role"`
	JoinedAt string `json:"joined_at"`
}

type wrappedGroupKey struct {
	Epoch            int    `json:"epoch"`
	WrappedKey       string `json:"wrapped_key"`
	WrapperID        string `json:"wrapper_id"`
	WrapperPublicKey string `json:"wrapper_public_key"`
}

type memberKey struct {
	UserID     string `json:"user_id"`
	WrappedKey string `json:"wrapped_key"`
}

type groupRotation struct {
	Epoch         int         `json:"epoch"`
	Keys          []memberKey `json:"keys"`
	EncryptedInfo string      `json:"encrypted_info"`
	// The signed members the keys were wrapped for (a new key), or the
	// removal (removing someone).
	Head  string       `json:"head,omitempty"`
	Event *signedEvent `json:"event,omitempty"`
}

func findUser(token, username string) (foundUser, error) {
	var result struct {
		User foundUser `json:"user"`
	}

	err := authorizedGet(token, "/api/users/by-username/"+url.PathEscape(username), &result)

	return result.User, err
}

func getGroupMembers(token, chatID string) ([]groupMember, error) {
	var result struct {
		Members []groupMember `json:"members"`
	}

	err := authorizedGet(token, chatPath(chatID)+"/members", &result)

	return result.Members, err
}

func getGroupKeys(token, chatID string) ([]wrappedGroupKey, error) {
	var result struct {
		Keys []wrappedGroupKey `json:"keys"`
	}

	err := authorizedGet(token, chatPath(chatID)+"/keys", &result)

	return result.Keys, err
}

func setGroupRole(token, chatID, userID, role string, event signedEvent) error {
	return authorizedJSON(token, http.MethodPut, chatPath(chatID)+"/members/"+url.PathEscape(userID)+"/role",
		map[string]any{"role": role, "event": event}, nil)
}

func getGroupEvents(token, chatID string) ([]signedEvent, error) {
	var result struct {
		Events []signedEvent `json:"events"`
	}

	err := authorizedGet(token, chatPath(chatID)+"/events", &result)

	return result.Events, err
}

// postGroupEvent: the start of a group made before members were signed,
// or a signing key for a member who had none (admins).
func postGroupEvent(token, chatID string, event signedEvent) error {
	return authorizedPost(token, chatPath(chatID)+"/events", map[string]any{"event": event}, nil)
}

// setSigningKey tells the server the account's signing key (it checks the
// events with it); the same key again is fine.
func setSigningKey(token string, privateKey []byte) error {
	return authorizedJSON(token, http.MethodPut, "/api/auth/signing-key",
		map[string]string{"signing_key": signingKeyOf(privateKey)}, nil)
}

func addGroupMemberAPI(token, chatID string, user foundUser, wrappedKey string, epoch int, event signedEvent) error {
	return authorizedPost(token, chatPath(chatID)+"/members", map[string]any{
		"user_id":     user.ID,
		"wrapped_key": wrappedKey,
		"epoch":       epoch,
		"event":       event,
	}, nil)
}

// removeGroupMemberAPI removes a member (with the next key) or leaves
// (rotation nil).
func removeGroupMemberAPI(token, chatID, userID string, rotation *groupRotation) error {
	var body any

	if rotation != nil {
		body = rotation
	}

	return authorizedJSON(token, http.MethodDelete, chatPath(chatID)+"/members/"+url.PathEscape(userID), body, nil)
}

// loadMembers loads the open group's members (names, presence, the
// group's screen).
func (m *model) loadMembers() tea.Cmd {
	if m.user == nil || m.chat == nil {
		return nil
	}

	chat, ok := m.chatByID(m.chat.id)
	if !ok || chat.Type != "group" {
		m.members = nil
		return nil
	}

	token := m.user.Token
	chatID := chat.ID
	me := m.user.User
	privateKey := m.user.PrivateKey
	known := m.copyKnown()

	return task(func() func(*model) tea.Cmd {
		// Checked each time: the banners and system messages follow it.
		signed, _ := signedMembers(token, me, privateKey, chatID, known)

		return func(m *model) tea.Cmd {
			if signed.listed == nil || m.user == nil || m.user.Token != token {
				return nil
			}

			// Kept only once it was found (not on a network error).
			if signed.info.status != "" {
				m.groupChains[chatID] = signed.info
			}

			if m.chat != nil && m.chat.id == chatID {
				m.members = signed.listed

				if m.menu != nil && m.menu.groupInfo == chatID {
					if chat, ok := m.chatByID(chatID); ok {
						cursor, filter := m.menu.cursor, m.menu.filter
						m.openMenu(m.groupInfoMenu(chat))
						m.menu.filter = filter
						m.menu.cursor = min(cursor, len(m.menu.shown())-1)
					}
				}
			}

			return nil
		}
	})
}

// memberName is a group member's username, from the members list.
func (m model) memberName(userID, fallback string) string {
	for _, member := range m.members {
		if member.ID == userID {
			return member.Username
		}
	}

	return fallback
}

// --- keys ---

// The group's key of an epoch, if this user has it.
func (m model) groupKeyOf(chatID string, epoch int) []byte {
	return m.groupKeys[chatID][epoch]
}

func (m *model) addGroupKey(chatID string, epoch int, key []byte) {
	if m.groupKeys[chatID] == nil {
		m.groupKeys[chatID] = map[int][]byte{}
	}

	m.groupKeys[chatID][epoch] = key

	// Messages that could not be read may be readable now.
	if m.chat != nil && m.chat.id == chatID {
		m.chat.cache = map[string][]string{}
	}
}

// refreshGroupKeys fetches an open group's keys again: older ones may
// have been passed on by other members (the apps do), for its history.
func (m *model) refreshGroupKeys(chatID string) tea.Cmd {
	if m.user == nil || m.groupKeysLoading[chatID] {
		return nil
	}

	token := m.user.Token
	m.groupKeysLoading[chatID] = true

	return task(func() func(*model) tea.Cmd {
		keys, err := getGroupKeys(token, chatID)

		return func(m *model) tea.Cmd {
			if m.user == nil || m.user.Token != token {
				return nil
			}

			delete(m.groupKeysLoading, chatID)

			if err == nil {
				m.unwrapGroupKeys(chatID, keys)
			}

			return nil
		}
	})
}

// unwrapGroupKeys keeps the keys wrapped for this user. A key counts only
// if whoever wrapped it still has the account key this computer knows
// them by (knownkeys.go): otherwise the server could hand out a key of its
// own and read what is written with it.
func (m *model) unwrapGroupKeys(chatID string, wrapped []wrappedGroupKey) {
	own, _ := publicKeyOf(m.user.PrivateKey)
	added := false

	for _, item := range wrapped {
		if m.groupKeyOf(chatID, item.Epoch) != nil {
			continue
		}

		if item.WrapperPublicKey != own {
			// Nobody to check the key against: the server could have made it.
			if item.WrapperID == "" {
				continue
			}

			known, ok := m.knownKeys[item.WrapperID]

			switch {
			case !ok:
				m.knownKeys[item.WrapperID] = item.WrapperPublicKey
				added = true
			case knownPublic(known) != item.WrapperPublicKey:
				m.groupDistrusted[chatID] = true
				continue
			}
		}

		key, err := unwrapGroupKey(item.WrappedKey, item.Epoch, chatID, m.user.PrivateKey, m.user.User.ID, item.WrapperPublicKey)
		if err == nil {
			m.addGroupKey(chatID, item.Epoch, key)
		}
	}

	if added {
		saveKnownKeys(m.user.User.ID, m.knownKeys)
	}
}

// loadGroupKeys fetches the keys of the groups whose current key is
// missing.
func (m *model) loadGroupKeys() tea.Cmd {
	if m.user == nil {
		return nil
	}

	var cmds []tea.Cmd

	for _, chat := range m.chats {
		// An admin's CLI signs the members of groups made before that was
		// done, without waiting for them to be opened: until then nobody
		// can make the group's next key (someone left).
		if chat.Type == "group" && chat.isAdmin() && !m.startChecked[chat.ID] {
			m.startChecked[chat.ID] = true
			cmds = append(cmds, m.checkMembers(chat.ID))
		}

		if chat.Type != "group" || m.groupKeyOf(chat.ID, chat.KeyEpoch) != nil || m.groupKeysLoading[chat.ID] {
			continue
		}

		chatID := chat.ID
		token := m.user.Token
		m.groupKeysLoading[chatID] = true

		cmds = append(cmds, task(func() func(*model) tea.Cmd {
			keys, err := getGroupKeys(token, chatID)

			return func(m *model) tea.Cmd {
				if m.user == nil || m.user.Token != token {
					return nil
				}

				delete(m.groupKeysLoading, chatID)

				if err == nil {
					m.unwrapGroupKeys(chatID, keys)
				}

				return nil
			}
		}))
	}

	return tea.Batch(cmds...)
}

// --- name ---

func (m model) groupInfoOf(chat Chat) (groupInfo, bool) {
	if chat.Type != "group" || chat.EncryptedInfo == "" {
		return groupInfo{}, false
	}

	return decryptGroupInfo(chat.EncryptedInfo, func(epoch int) []byte { return m.groupKeyOf(chat.ID, epoch) }, chat.ID)
}

// chatName is what a chat is called: the other user's username, or the
// group's name.
func (m model) chatName(chat Chat) string {
	if chat.Type == "saved" {
		return savedTitle
	}

	if chat.Type != "group" {
		return chat.Username
	}

	if info, ok := m.groupInfoOf(chat); ok {
		return info.Name
	}

	return "Group"
}

// chatTitle: "@user", or the group's name.
func (m model) chatTitle(chat Chat) string {
	if chat.Type == "group" || chat.Type == "saved" {
		return m.chatName(chat)
	}

	return "@" + chat.Username
}

// --- system messages ---

type systemUser struct {
	ID       string `json:"id"`
	Username string `json:"username"`
}

type systemEvent struct {
	Type  string       `json:"type"`
	Users []systemUser `json:"users"`
	User  *systemUser  `json:"user"`
	Role  string       `json:"role"`
	// The signed event it is about, if any.
	Seq *int `json:"seq"`
}

// groupSystemText is systemText, saying so when the signed members do not
// back what the server wrote.
func (m model) groupSystemText(chatID, senderID, senderUsername, content string) string {
	text := systemText(senderID, senderUsername, content, m.user.User.ID)

	if m.systemUnsigned(chatID, content) {
		text += " (not signed by an admin)"
	}

	return text
}

// systemUnsigned: a message the server wrote names a signed event (seq)
// that is missing or says something else.
func (m model) systemUnsigned(chatID, content string) bool {
	info, ok := m.groupChains[chatID]
	var event systemEvent

	if !ok || info.status == "none" || json.Unmarshal([]byte(content), &event) != nil || event.Seq == nil {
		return false
	}

	wanted := map[string]string{"created": "start", "added": "add", "removed": "remove", "left": "gone", "role": "role"}
	target := ""

	if len(event.Users) > 0 {
		target = strings.ToLower(event.Users[0].ID)
	} else if event.User != nil {
		target = strings.ToLower(event.User.ID)
	}

	for _, signed := range info.events {
		if signed.Seq == *event.Seq {
			parsed, ok := parseEvent(signed.Body)

			return !ok || wanted[event.Type] != parsed.kind || !strings.HasPrefix(parsed.payload, target)
		}
	}

	return true
}

// systemText is what a message the server wrote about a group says, e.g.
// "@ann added @bob".
func systemText(senderID, senderUsername, content, ownID string) string {
	name := func(u systemUser) string {
		if u.ID == ownID {
			return "you"
		}

		return "@" + u.Username
	}

	names := func(users []systemUser) string {
		var parts []string

		for _, u := range users {
			parts = append(parts, name(u))
		}

		return strings.Join(parts, ", ")
	}

	actor := "@" + senderUsername

	if senderID == ownID {
		actor = "You"
	}

	var event systemEvent

	if json.Unmarshal([]byte(content), &event) != nil {
		return "Group changed"
	}

	switch event.Type {
	case "created":
		return actor + " created the group"
	case "added":
		return actor + " added " + names(event.Users)
	case "removed":
		return actor + " removed " + names(event.Users)
	case "left":
		return actor + " left the group"
	case "role":
		if event.User == nil {
			break
		}

		if event.Role == "admin" {
			return actor + " made " + name(*event.User) + " an admin"
		}

		return actor + " made " + name(*event.User) + " a member"
	case "info":
		return actor + " changed the group's name or photo"
	case "owner":
		if event.User == nil {
			break
		}

		if event.User.ID == ownID {
			return "You are now the owner"
		}

		return "@" + event.User.Username + " is now the owner"
	}

	return "Group changed"
}

// --- signed members (group_chain.go) ---

// chainInfo is what this computer last found of a group's signed members.
type chainInfo struct {
	// "ok", "none" (not signed yet) or "broken" (an event does not check out).
	status string
	events []signedEvent
	// Usernames the server lists that the chain does not prove.
	unconfirmed []string
}

type signedGroup struct {
	state *chainState
	// In the chain and listed by the server, with the keys the chain holds.
	members []chainMember
	// Listed by the server, not in the chain: nothing is wrapped for them.
	unconfirmed []groupMember
	// Who the server lists (nil if that failed).
	listed []groupMember
	info   chainInfo
}

var errMembersUnchecked = errors.New("this group's members could not be checked: its key is not shared with anyone from here")

func loadChain(token, chatID string) (*chainState, chainInfo, error) {
	events, err := getGroupEvents(token, chatID)

	switch {
	case err != nil:
		return nil, chainInfo{}, err
	case len(events) == 0:
		return nil, chainInfo{status: "none"}, nil
	}

	if result := verifyChain(chatID, events); result.OK {
		return result.State, chainInfo{status: "ok", events: events}, nil
	}

	return nil, chainInfo{status: "broken"}, nil
}

// startChain: a group made before members were signed; its owner's or an
// admin's CLI signs who is in it now (the one time the server's list is
// taken as it is).
func startChain(token, ownID string, privateKey []byte, chatID string, listed []groupMember, known map[string]string) error {
	i := slices.IndexFunc(listed, func(m groupMember) bool { return m.ID == ownID })

	if i < 0 || listed[i].Role == "member" {
		return errors.New("this group's members are not signed yet: an admin's updated app does it when they open it")
	}

	if err := setSigningKey(token, privateKey); err != nil {
		return err
	}

	own, err := publicKeyOf(privateKey)
	if err != nil {
		return err
	}

	sorted := slices.Clone(listed)
	slices.SortStableFunc(sorted, func(a, b groupMember) int {
		return cmp.Or(strings.Compare(a.JoinedAt, b.JoinedAt), strings.Compare(a.ID, b.ID))
	})

	members := make([]chainMember, len(sorted))

	for i, m := range sorted {
		members[i] = chainMember{ID: m.ID, Role: m.Role, PublicKey: m.PublicKey, SigningKey: m.SigningKey}

		if m.ID == ownID {
			members[i].PublicKey, members[i].SigningKey = own, signingKeyOf(privateKey)
		} else if m.PublicKey == "" || peerKeyChanged(known, m.ID, m.PublicKey, m.SigningKey) {
			return errors.New("a member's security key has changed: compare safety codes before the group's members are signed")
		}
	}

	err = postGroupEvent(token, chatID, makeEvent(nil, chatID, "start", ownID, startPayload(members), privateKey))

	// Someone else started it meanwhile: theirs is loaded next.
	var apiErr *apiError
	if errors.As(err, &apiErr) && apiErr.status == http.StatusConflict {
		return nil
	}

	return err
}

// giveSigningKeys: members on an older app had no signing key when they
// were signed in; an admin's CLI gives the one their app has set since (as
// the server says, like when adding someone).
func giveSigningKeys(token, ownID string, privateKey []byte, chatID string, state *chainState, info chainInfo, listed []groupMember) (*chainState, chainInfo) {
	if i := findMember(state.Members, ownID); i < 0 || state.Members[i].Role == "member" {
		return state, info
	}

	for _, m := range state.Members {
		j := slices.IndexFunc(listed, func(l groupMember) bool { return l.ID == m.ID })

		if m.SigningKey != "" || j < 0 || listed[j].SigningKey == "" || listed[j].PublicKey != m.PublicKey {
			continue
		}

		event := makeEvent(state, chatID, "add", ownID, addPayload(m.ID, m.PublicKey, listed[j].SigningKey), privateKey)

		if postGroupEvent(token, chatID, event) != nil {
			break
		}

		next, nextInfo, err := loadChain(token, chatID)
		if err != nil || nextInfo.status != "ok" {
			return state, info
		}

		state, info = next, nextInfo
	}

	return state, info
}

// signedMembers: the group's members as this computer checks them; an
// error if they cannot be (not signed yet and this user is no admin, or an
// event that does not check out). info and listed are set when known.
func signedMembers(token string, me Account, privateKey []byte, chatID string, known map[string]string) (signedGroup, error) {
	listed, err := getGroupMembers(token, chatID)
	if err != nil {
		return signedGroup{}, err
	}

	result := signedGroup{listed: listed}

	state, info, err := loadChain(token, chatID)
	if err != nil {
		return result, err
	}

	if info.status == "none" {
		result.info = info

		if err := startChain(token, me.ID, privateKey, chatID, listed, known); err != nil {
			return result, err
		}

		if state, info, err = loadChain(token, chatID); err != nil {
			return result, err
		}
	}

	if info.status == "ok" {
		state, info = giveSigningKeys(token, me.ID, privateKey, chatID, state, info, listed)
	}

	result.info = info

	if info.status != "ok" {
		return result, errMembersUnchecked
	}

	listedIDs := map[string]bool{}

	for _, l := range listed {
		listedIDs[l.ID] = true

		if findMember(state.Members, l.ID) < 0 {
			result.unconfirmed = append(result.unconfirmed, l)
			result.info.unconfirmed = append(result.info.unconfirmed, l.Username)
		}
	}

	for _, c := range state.Members {
		if listedIDs[c.ID] {
			result.members = append(result.members, c)
		}
	}

	result.state = state

	return result, nil
}

// everyoneSigned: a new key goes to every member the server lists, so it is
// refused while some of them are not signed.
func (g signedGroup) everyoneSigned() error {
	if len(g.unconfirmed) == 0 {
		return nil
	}

	names := make([]string, len(g.unconfirmed))

	for i, u := range g.unconfirmed {
		names[i] = "@" + u.Username
	}

	verb := "are"

	if len(names) == 1 {
		verb = "is"
	}

	return fmt.Errorf("%s %s listed in this group, but no admin added them: the group's key is not shared with them", strings.Join(names, ", "), verb)
}

// usersOf: the signed members, to wrap a key for, but `except`.
func (g signedGroup) usersOf(except string) []foundUser {
	var users []foundUser

	for _, c := range g.members {
		if c.ID != except {
			users = append(users, foundUser{ID: c.ID, PublicKey: c.PublicKey})
		}
	}

	return users
}

// checkMembers checks a group's signed members in the background (an
// admin's CLI signs a group made before), for the banners.
func (m *model) checkMembers(chatID string) tea.Cmd {
	token := m.user.Token
	me := m.user.User
	privateKey := m.user.PrivateKey
	known := m.copyKnown()

	return task(func() func(*model) tea.Cmd {
		signed, _ := signedMembers(token, me, privateKey, chatID, known)

		return func(m *model) tea.Cmd {
			if signed.info.status != "" && m.user != nil && m.user.Token == token {
				m.groupChains[chatID] = signed.info
			}

			return nil
		}
	})
}

// membersTrouble is what is wrong with a group's members as this computer
// last found them ("" if nothing); danger is false for "not signed yet".
func (m model) membersTrouble(chatID string) (text string, danger bool) {
	info, ok := m.groupChains[chatID]

	switch {
	case !ok:
		return "", false
	case info.status == "broken":
		return "This group's list of members does not check out: a change in it was not made by an admin. Its key is not shared with anyone from here.", true
	case len(info.unconfirmed) > 0:
		names := "@" + strings.Join(info.unconfirmed, ", @")
		verb := "are"

		if len(info.unconfirmed) == 1 {
			verb = "is"
		}

		return names + " " + verb + " listed here, but no admin added them. The group's key is not shared with them.", true
	case info.status == "none":
		return "This group's members are not signed yet: an admin's updated app signs them when they open it.", false
	}

	return "", false
}

// --- changes ---

var errGroupKeyMissing = errors.New("the group's key has not loaded yet")

func withPublicKeys(users []foundUser) error {
	for _, u := range users {
		if u.PublicKey == "" {
			return fmt.Errorf("@%s has not set up end-to-end encryption yet", u.Username)
		}
	}

	return nil
}

// wrapFor wraps a key of the group for these members.
func wrapFor(key []byte, epoch int, chatID string, privateKey []byte, members []foundUser) ([]memberKey, error) {
	if err := withPublicKeys(members); err != nil {
		return nil, err
	}

	keys := make([]memberKey, 0, len(members))

	for _, member := range members {
		wrapped, err := wrapGroupKey(key, epoch, chatID, privateKey, member.ID, member.PublicKey)
		if err != nil {
			return nil, err
		}

		keys = append(keys, memberKey{UserID: member.ID, WrappedKey: wrapped})
	}

	return keys, nil
}

// createGroup creates a group with these members; returns its id and key.
func createGroup(token string, me foundUser, privateKey []byte, name string, members []foundUser) (string, []byte, error) {
	id := newMessageID()
	key := newGroupKey()
	everyone := append([]foundUser{me}, members...)

	keys, err := wrapFor(key, 1, id, privateKey, everyone)
	if err != nil {
		return "", nil, err
	}

	if err := setSigningKey(token, privateKey); err != nil {
		return "", nil, err
	}

	// Who is in it is signed from the start.
	chain := []chainMember{{ID: me.ID, Role: "owner", PublicKey: me.PublicKey, SigningKey: signingKeyOf(privateKey)}}

	for _, u := range members {
		chain = append(chain, chainMember{ID: u.ID, Role: "member", PublicKey: u.PublicKey, SigningKey: u.SigningKey})
	}

	err = authorizedPost(token, "/api/groups", map[string]any{
		"id":             id,
		"encrypted_info": encryptGroupInfo(groupInfo{Name: name}, key, 1, id),
		"keys":           keys,
		"event":          makeEvent(nil, id, "start", me.ID, startPayload(chain), privateKey),
	}, nil)

	return id, key, err
}

// nextGroupKey makes the group's next key for these members (signed ones,
// with the keys the chain holds), with the info encrypted with it.
func nextGroupKey(chat Chat, info groupInfo, privateKey []byte, members []foundUser) (*groupRotation, []byte, error) {
	epoch := chat.KeyEpoch + 1
	key := newGroupKey()

	keys, err := wrapFor(key, epoch, chat.ID, privateKey, members)
	if err != nil {
		return nil, nil, err
	}

	return &groupRotation{Epoch: epoch, Keys: keys, EncryptedInfo: encryptGroupInfo(info, key, epoch, chat.ID)}, key, nil
}

// groupChange runs a change of the group in the background, then reloads
// the chats and the group's members.
func (m *model) groupChange(work func(token string) (func(*model), error), done string) tea.Cmd {
	token := m.user.Token

	return task(func() func(*model) tea.Cmd {
		apply, err := work(token)

		return func(m *model) tea.Cmd {
			if m.user == nil || m.user.Token != token {
				return nil
			}

			if err != nil {
				return m.fail(err)
			}

			if apply != nil {
				apply(m)
			}

			cmds := []tea.Cmd{m.loadChats(), m.loadMembers()}

			if done != "" {
				cmds = append(cmds, m.showToast(done, false))
			}

			return tea.Batch(cmds...)
		}
	})
}

// rotateKey makes the group's next key (an admin wants one, or someone
// left).
func (m *model) rotateKey(chat Chat) tea.Cmd {
	info, ok := m.groupInfoOf(chat)
	if !ok {
		return m.fail(errGroupKeyMissing)
	}

	privateKey := m.user.PrivateKey
	me := m.user.User
	known := m.copyKnown()

	return m.groupChange(func(token string) (func(*model), error) {
		rotation, key, err := signedRotation(token, me, privateKey, chat, info, known)
		if err != nil {
			return nil, err
		}

		if err := authorizedPost(token, chatPath(chat.ID)+"/keys", rotation, nil); err != nil {
			return nil, err
		}

		return func(m *model) { m.addGroupKey(chat.ID, rotation.Epoch, key) }, nil
	}, "The group has a new key")
}

func (m *model) addMember(chat Chat, username string) tea.Cmd {
	key := m.groupKeyOf(chat.ID, chat.KeyEpoch)
	if key == nil {
		return m.fail(errGroupKeyMissing)
	}

	privateKey := m.user.PrivateKey
	me := m.user.User
	known := m.copyKnown()

	return m.groupChange(func(token string) (func(*model), error) {
		user, err := findUser(token, username)
		if err != nil {
			return nil, err
		}

		return nil, addSigned(token, me, privateKey, chat, key, user, known)
	}, "@"+username+" added")
}

// addSigned adds a user (an admin), signed with the keys this computer
// knows them by, with the group's key wrapped for them.
func addSigned(token string, me Account, privateKey []byte, chat Chat, key []byte, user foundUser, known map[string]string) error {
	if peerKeyChanged(known, user.ID, user.PublicKey, user.SigningKey) {
		return fmt.Errorf("@%s's security key has changed: compare safety codes first", user.Username)
	}

	keys, err := wrapFor(key, chat.KeyEpoch, chat.ID, privateKey, []foundUser{user})
	if err != nil {
		return err
	}

	signed, err := signedMembers(token, me, privateKey, chat.ID, known)
	if err != nil {
		return err
	}

	event := makeEvent(signed.state, chat.ID, "add", me.ID, addPayload(user.ID, user.PublicKey, user.SigningKey), privateKey)

	return addGroupMemberAPI(token, chat.ID, user, keys[0].WrappedKey, chat.KeyEpoch, event)
}

// signedRotation is the group's next key for its signed members, refused
// while the server lists someone they do not hold.
func signedRotation(token string, me Account, privateKey []byte, chat Chat, info groupInfo, known map[string]string) (*groupRotation, []byte, error) {
	signed, err := signedMembers(token, me, privateKey, chat.ID, known)
	if err != nil {
		return nil, nil, err
	}

	if err := signed.everyoneSigned(); err != nil {
		return nil, nil, err
	}

	rotation, key, err := nextGroupKey(chat, info, privateKey, signed.usersOf(""))
	if err != nil {
		return nil, nil, err
	}

	rotation.Head = signed.state.Head

	return rotation, key, nil
}

// removeMember removes a member; the others get the next key right away.
func (m *model) removeMember(chat Chat, member groupMember) tea.Cmd {
	info, ok := m.groupInfoOf(chat)
	if !ok {
		return m.fail(errGroupKeyMissing)
	}

	privateKey := m.user.PrivateKey
	me := m.user.User
	known := m.copyKnown()

	return m.groupChange(func(token string) (func(*model), error) {
		signed, err := signedMembers(token, me, privateKey, chat.ID, known)
		if err != nil {
			return nil, err
		}

		if err := signed.everyoneSigned(); err != nil {
			return nil, err
		}

		rotation, key, err := nextGroupKey(chat, info, privateKey, signed.usersOf(member.ID))
		if err != nil {
			return nil, err
		}

		event := makeEvent(signed.state, chat.ID, "remove", me.ID, strings.ToLower(member.ID), privateKey)
		rotation.Event = &event

		if err := removeGroupMemberAPI(token, chat.ID, member.ID, rotation); err != nil {
			return nil, err
		}

		return func(m *model) { m.addGroupKey(chat.ID, rotation.Epoch, key) }, nil
	}, "@"+member.Username+" removed")
}

func (m *model) setRole(chat Chat, member groupMember, role string) tea.Cmd {
	privateKey := m.user.PrivateKey
	me := m.user.User
	known := m.copyKnown()

	return m.groupChange(func(token string) (func(*model), error) {
		signed, err := signedMembers(token, me, privateKey, chat.ID, known)
		if err != nil {
			return nil, err
		}

		event := makeEvent(signed.state, chat.ID, "role", me.ID, rolePayload(member.ID, role), privateKey)

		return nil, setGroupRole(token, chat.ID, member.ID, role, event)
	}, "")
}

// renameGroup changes the group's name (its photo stays).
func (m *model) renameGroup(chat Chat, name string) tea.Cmd {
	key := m.groupKeyOf(chat.ID, chat.KeyEpoch)
	info, ok := m.groupInfoOf(chat)

	if key == nil || !ok {
		return m.fail(errGroupKeyMissing)
	}

	info.Name = name

	return m.groupChange(func(token string) (func(*model), error) {
		return nil, authorizedJSON(token, http.MethodPut, chatPath(chat.ID)+"/info", map[string]string{
			"encrypted_info": encryptGroupInfo(info, key, chat.KeyEpoch, chat.ID),
		}, nil)
	}, "Renamed")
}

func (m *model) leaveGroup(chat Chat) tea.Cmd {
	userID := m.user.User.ID

	return m.groupChange(func(token string) (func(*model), error) {
		if err := removeGroupMemberAPI(token, chat.ID, userID, nil); err != nil {
			return nil, err
		}

		return func(m *model) {
			if i := m.findChat(chat.ID); i >= 0 {
				m.chats = append(m.chats[:i], m.chats[i+1:]...)
			}

			if m.chat != nil && m.chat.id == chat.ID {
				m.closeChat()
			}
		}, nil
	}, "You left the group")
}

// reencryptForGroup: the server refused a group message because the
// group's key changed (or has to: someone left) since it was encrypted.
// Makes the new key if needed and returns the message encrypted again.
//
// keys: the group's keys the model has; known: the model's known keys
// (a copy), to check who wrapped new ones, as unwrapGroupKeys does.
func reencryptForGroup(token string, me Account, privateKey []byte, keys map[int][]byte, known map[string]string, message Message) (string, map[int][]byte, error) {
	keyOf := func(epoch int) []byte { return keys[epoch] }
	text, status := decryptGroupMessage(message.Content, message.ID, me.ID, keyOf, message.ChatID)

	if status != decryptOK {
		return "", nil, errors.New("this message can no longer be sent")
	}

	chats, err := getChats(token)
	if err != nil {
		return "", nil, err
	}

	var chat *Chat

	for i := range chats {
		if chats[i].ID == message.ChatID {
			chat = &chats[i]
		}
	}

	if chat == nil || chat.Type != "group" {
		return "", nil, errors.New("you are no longer in this group")
	}

	wrapped, err := getGroupKeys(token, chat.ID)
	if err != nil {
		return "", nil, err
	}

	fresh := map[int][]byte{}

	for epoch, key := range keys {
		fresh[epoch] = key
	}

	own, _ := publicKeyOf(privateKey)

	for _, item := range wrapped {
		trusted := item.WrapperPublicKey == own || (item.WrapperID != "" &&
			(known[item.WrapperID] == "" || knownPublic(known[item.WrapperID]) == item.WrapperPublicKey))

		if fresh[item.Epoch] == nil && trusted {
			if key, err := unwrapGroupKey(item.WrappedKey, item.Epoch, chat.ID, privateKey, me.ID, item.WrapperPublicKey); err == nil {
				fresh[item.Epoch] = key
			}
		}
	}

	epoch := chat.KeyEpoch

	if chat.RotationNeeded {
		info, ok := decryptGroupInfo(chat.EncryptedInfo, func(e int) []byte { return fresh[e] }, chat.ID)
		if !ok {
			return "", nil, errGroupKeyMissing
		}

		rotation, key, err := signedRotation(token, me, privateKey, *chat, info, known)
		if err != nil {
			return "", nil, err
		}

		if err := authorizedPost(token, chatPath(chat.ID)+"/keys", rotation, nil); err != nil {
			return "", nil, err
		}

		epoch = rotation.Epoch
		fresh[epoch] = key
	}

	key := fresh[epoch]
	if key == nil {
		return "", nil, errGroupKeyMissing
	}

	return encryptGroupMessage(text, message.ID, me.ID, key, epoch, chat.ID), fresh, nil
}
