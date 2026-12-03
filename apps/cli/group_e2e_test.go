//go:build e2e

package main

// Signed group members against a running local server (apps/server, with
// its database): go test -tags e2e -run E2E ./...
// OSTRICH_SERVER defaults to http://localhost:3000; the database is changed
// by psql with apps/server/.env (a member the server adds by itself, a
// group made before members were signed). It makes throwaway accounts.

import (
	"bufio"
	"crypto/rand"
	"encoding/hex"
	"os"
	"os/exec"
	"strings"
	"testing"
)

func e2eSQL(t *testing.T, query string) {
	t.Helper()

	file, err := os.Open("../server/.env")
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()

	env := os.Environ()
	names := map[string]string{"DB_HOST": "PGHOST", "DB_PORT": "PGPORT", "DB_NAME": "PGDATABASE", "DB_USER": "PGUSER", "DB_PASSWORD": "PGPASSWORD"}

	for scanner := bufio.NewScanner(file); scanner.Scan(); {
		if name, value, ok := strings.Cut(scanner.Text(), "="); ok && names[name] != "" {
			env = append(env, names[name]+"="+strings.Trim(value, `"'`))
		}
	}

	cmd := exec.Command("psql", "-v", "ON_ERROR_STOP=1", "-qc", query)
	cmd.Env = env

	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("psql: %v %s", err, out)
	}
}

func e2eUser(t *testing.T) *LoginResponse {
	t.Helper()

	suffix := make([]byte, 4)
	_, _ = rand.Read(suffix)

	user, err := registerWithCredentials("e2e"+hex.EncodeToString(suffix), "e2e-password-"+hex.EncodeToString(suffix))
	if err != nil {
		t.Fatal(err)
	}

	if err := setSigningKey(user.Token, user.PrivateKey); err != nil {
		t.Fatal(err)
	}

	return user
}

func asFound(t *testing.T, u *LoginResponse) foundUser {
	t.Helper()

	found, err := findUser(u.Token, u.User.Username)
	if err != nil {
		t.Fatal(err)
	}

	return found
}

func groupOf(t *testing.T, u *LoginResponse, chatID string) Chat {
	t.Helper()

	chats, err := getChats(u.Token)
	if err != nil {
		t.Fatal(err)
	}

	for _, c := range chats {
		if c.ID == chatID {
			return c
		}
	}

	t.Fatalf("@%s is not in the group", u.User.Username)

	return Chat{}
}

func signedIDs(t *testing.T, u *LoginResponse, chatID string) (signedGroup, error) {
	t.Helper()

	return signedMembers(u.Token, u.User, u.PrivateKey, chatID, map[string]string{})
}

func TestE2ESignedGroupMembers(t *testing.T) {
	serverURL = envOr("OSTRICH_SERVER", "http://localhost:3000")

	a, b, c, ghost := e2eUser(t), e2eUser(t), e2eUser(t), e2eUser(t)
	aFound := asFound(t, a)

	// Made signed, with B; A adds C, makes B an admin.
	chatID, key, err := createGroup(a.Token, aFound, a.PrivateKey, "e2e", []foundUser{asFound(t, b)})
	if err != nil {
		t.Fatal(err)
	}

	if err := addSigned(a.Token, a.User, a.PrivateKey, groupOf(t, a, chatID), key, asFound(t, c), map[string]string{}); err != nil {
		t.Fatal("add:", err)
	}

	signed, err := signedIDs(t, a, chatID)
	if err != nil {
		t.Fatal(err)
	}

	role := makeEvent(signed.state, chatID, "role", a.User.ID, rolePayload(b.User.ID, "admin"), a.PrivateKey)
	if err := setGroupRole(a.Token, chatID, b.User.ID, "admin", role); err != nil {
		t.Fatal("role:", err)
	}

	// B checks the same chain.
	signed, err = signedIDs(t, b, chatID)
	if err != nil || len(signed.members) != 3 || len(signed.unconfirmed) != 0 {
		t.Fatalf("B sees %d members, %v unconfirmed: %v", len(signed.members), signed.unconfirmed, err)
	}

	// An event signed by someone who may not (C, a member) is refused.
	forged := makeEvent(signed.state, chatID, "add", c.User.ID, addPayload(ghost.User.ID, asFound(t, ghost).PublicKey, signingKeyOf(ghost.PrivateKey)), c.PrivateKey)
	if postGroupEvent(c.Token, chatID, forged) == nil {
		t.Fatal("a member's add was taken")
	}

	// The server adds a member by itself: listed, never proven, no new key.
	e2eSQL(t, "INSERT INTO chat_members (chat_id, user_id) VALUES ('"+chatID+"', '"+ghost.User.ID+"')")

	signed, err = signedIDs(t, a, chatID)
	if err != nil || len(signed.unconfirmed) != 1 || signed.unconfirmed[0].ID != ghost.User.ID || signed.info.unconfirmed[0] != ghost.User.Username {
		t.Fatalf("ghost not caught: %+v %v", signed.unconfirmed, err)
	}

	info, _ := decryptGroupInfo(groupOf(t, a, chatID).EncryptedInfo, func(int) []byte { return key }, chatID)

	if _, _, err := signedRotation(a.Token, a.User, a.PrivateKey, groupOf(t, a, chatID), info, map[string]string{}); err == nil {
		t.Fatal("a new key was made while a ghost is listed")
	}

	e2eSQL(t, "DELETE FROM chat_members WHERE chat_id = '"+chatID+"' AND user_id = '"+ghost.User.ID+"'")

	// B (admin) removes C with the next key: B has it, C does not.
	signed, err = signedIDs(t, b, chatID)
	if err != nil {
		t.Fatal(err)
	}

	rotation, _, err := nextGroupKey(groupOf(t, b, chatID), info, b.PrivateKey, signed.usersOf(c.User.ID))
	if err != nil {
		t.Fatal(err)
	}

	remove := makeEvent(signed.state, chatID, "remove", b.User.ID, strings.ToLower(c.User.ID), b.PrivateKey)
	rotation.Event = &remove

	if err := removeGroupMemberAPI(b.Token, chatID, c.User.ID, rotation); err != nil {
		t.Fatal("remove:", err)
	}

	wrapped, err := getGroupKeys(a.Token, chatID)
	if err != nil || !hasEpoch(wrapped, rotation.Epoch) {
		t.Fatalf("A has no key %d: %v", rotation.Epoch, err)
	}

	// B leaves (the server's "gone"); A's chain still checks out.
	if err := removeGroupMemberAPI(b.Token, chatID, b.User.ID, nil); err != nil {
		t.Fatal("leave:", err)
	}

	signed, err = signedIDs(t, a, chatID)
	if err != nil || len(signed.members) != 1 || signed.members[0].ID != a.User.ID {
		t.Fatalf("after B left: %+v %v", signed.members, err)
	}

	// A group made before members were signed: a member cannot start its
	// chain, an admin can.
	oldID, _, err := createGroup(a.Token, aFound, a.PrivateKey, "old", []foundUser{asFound(t, c)})
	if err != nil {
		t.Fatal(err)
	}

	e2eSQL(t, "DELETE FROM group_events WHERE chat_id = '"+oldID+"'")

	if signed, err := signedIDs(t, c, oldID); err == nil || signed.info.status != "none" {
		t.Fatalf("a member started the chain: %v %q", err, signed.info.status)
	}

	if signed, err := signedIDs(t, a, oldID); err != nil || len(signed.members) != 2 {
		t.Fatalf("the owner could not start the chain: %v", err)
	}

	if signed, err := signedIDs(t, c, oldID); err != nil || len(signed.members) != 2 {
		t.Fatalf("C does not check the started chain: %v", err)
	}
}

func hasEpoch(keys []wrappedGroupKey, epoch int) bool {
	for _, k := range keys {
		if k.Epoch == epoch {
			return true
		}
	}

	return false
}
