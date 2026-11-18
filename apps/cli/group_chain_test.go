package main

// The signed members of a group: the vectors written by the app
// (apps/mobile-web/src/crypto/group-chain.test.ts checks the same) and
// what must be refused.

import (
	"encoding/base64"
	"encoding/json"
	"os"
	"reflect"
	"strings"
	"testing"
)

type chainVectors struct {
	GroupID     string `json:"group_id"`
	SenderID    string `json:"sender_id"`
	MemberIDB   string `json:"member_id_b"`
	PrivateKeyA string `json:"private_key_a"`
	PrivateKeyB string `json:"private_key_b"`
	PublicKeyA  string `json:"public_key_a"`
	PublicKeyB  string `json:"public_key_b"`
	Chain       struct {
		PrivateKeyC  string        `json:"private_key_c"`
		MemberIDC    string        `json:"member_id_c"`
		SigningKeyA  string        `json:"signing_key_a"`
		SigningKeyB  string        `json:"signing_key_b"`
		SigningKeyC  string        `json:"signing_key_c"`
		Events       []signedEvent `json:"events"`
		Head         string        `json:"head"`
		FinalMembers []chainMember `json:"final_members"`
		SafetyCodeV2 []string      `json:"safety_code_v2"`
	} `json:"group_chain"`
}

func loadChainVectors(t *testing.T) (chainVectors, map[string][]byte) {
	t.Helper()

	data, err := os.ReadFile("../../shared/test-vectors/crypto-vectors.json")
	if err != nil {
		t.Fatal(err)
	}

	var v chainVectors

	if err := json.Unmarshal(data, &v); err != nil {
		t.Fatal(err)
	}

	keys := map[string][]byte{}

	for name, text := range map[string]string{"a": v.PrivateKeyA, "b": v.PrivateKeyB, "c": v.Chain.PrivateKeyC} {
		if keys[name], err = base64.StdEncoding.DecodeString(text); err != nil {
			t.Fatal(err)
		}
	}

	return v, keys
}

func TestChainSigningKeysAndSafetyCode(t *testing.T) {
	v, keys := loadChainVectors(t)

	if signingKeyOf(keys["a"]) != v.Chain.SigningKeyA || signingKeyOf(keys["c"]) != v.Chain.SigningKeyC {
		t.Fatal("signing keys differ from the app's")
	}

	for _, swap := range []bool{false, true} {
		a := []string{v.PublicKeyA, v.Chain.SigningKeyA}
		b := []string{v.PublicKeyB, v.Chain.SigningKeyB}

		if swap {
			a, b = b, a
		}

		code, err := safetyCodeV2(a[0], a[1], b[0], b[1])
		if err != nil || !reflect.DeepEqual(code, v.Chain.SafetyCodeV2) {
			t.Fatalf("safety code v2 = %v, want %v", code, v.Chain.SafetyCodeV2)
		}
	}
}

func TestChainVectors(t *testing.T) {
	v, keys := loadChainVectors(t)
	result := verifyChain(v.GroupID, v.Chain.Events)

	if !result.OK || result.State.Head != v.Chain.Head || !reflect.DeepEqual(result.State.Members, v.Chain.FinalMembers) {
		t.Fatalf("chain: %+v", result)
	}

	// Made byte for byte as the app makes it (Ed25519 is deterministic).
	first := verifyChain(v.GroupID, v.Chain.Events[:1])
	c := verifyChain(v.GroupID, v.Chain.Events[:2]).State.Members[2]
	remade := makeEvent(first.State, v.GroupID, "add", v.SenderID, addPayload(c.ID, c.PublicKey, c.SigningKey), keys["a"])

	if remade != v.Chain.Events[1] {
		t.Fatalf("remade event differs:\n%q\n%q", remade.Body, v.Chain.Events[1].Body)
	}
}

func TestChainRefusals(t *testing.T) {
	v, keys := loadChainVectors(t)
	events := v.Chain.Events
	ghost := "11111111-2222-4333-8444-555555555555"
	at := func(n int) *chainState { return verifyChain(v.GroupID, events[:n]).State }
	with := func(n int, extra ...signedEvent) []signedEvent {
		return append(append([]signedEvent{}, events[:n]...), extra...)
	}

	cases := []struct {
		name   string
		chain  []signedEvent
		reason string
	}{
		{"member adds", with(2, makeEvent(at(2), v.GroupID, "add", v.Chain.MemberIDC, addPayload(ghost, v.PublicKeyA, v.Chain.SigningKeyA), keys["c"])), "add not by an admin"},
		{"signed by someone else", with(1, makeEvent(at(1), v.GroupID, "add", v.SenderID, addPayload(ghost, v.PublicKeyB, v.Chain.SigningKeyB), keys["b"])), "bad signature"},
		{"changed body", with(1, signedEvent{Seq: 1, Body: strings.Replace(events[1].Body, ",", ";", 1), Sig: events[1].Sig}), "bad signature"},
		{"skipped event", []signedEvent{events[0], events[2]}, "event out of place"},
		{"no start", nil, "no start"},
		{"admin removes owner", with(3, makeEvent(at(3), v.GroupID, "remove", v.MemberIDB, v.SenderID, keys["b"])), "remove not allowed"},
		{"signed gone", with(3, signedEvent{Seq: 3, Body: goneEvent(at(3), v.GroupID, v.SenderID).Body, Sig: events[2].Sig}), "malformed event"},
	}

	for _, c := range cases {
		if result := verifyChain(v.GroupID, c.chain); result.OK || result.Reason != c.reason {
			t.Errorf("%s: ok=%v reason=%q, want %q", c.name, result.OK, result.Reason, c.reason)
		}
	}

	gone := goneEvent(at(3), v.GroupID, v.SenderID)

	if gone != events[3] {
		t.Fatal("gone differs from the vectors'")
	}

	result := verifyChain(v.GroupID, with(3, gone))

	if !result.OK || result.State.Members[0].ID != v.MemberIDB || result.State.Members[0].Role != "owner" {
		t.Fatalf("gone of the owner: %+v", result)
	}
}

func TestChainSigningKeyLater(t *testing.T) {
	v, keys := loadChainVectors(t)
	members := verifyChain(v.GroupID, v.Chain.Events[:1]).State.Members
	a, b := members[0], members[1]
	b.SigningKey = ""
	start := makeEvent(nil, v.GroupID, "start", v.SenderID, startPayload([]chainMember{a, b}), keys["a"])
	admin := makeEvent(verifyChain(v.GroupID, []signedEvent{start}).State, v.GroupID, "role", v.SenderID, rolePayload(v.MemberIDB, "admin"), keys["a"])
	before := verifyChain(v.GroupID, []signedEvent{start, admin})

	if !before.OK {
		t.Fatal(before.Reason)
	}

	cannot := makeEvent(before.State, v.GroupID, "add", v.MemberIDB, addPayload(v.Chain.MemberIDC, v.PublicKeyA, v.Chain.SigningKeyC), keys["b"])

	if r := verifyChain(v.GroupID, []signedEvent{start, admin, cannot}); r.OK || r.Reason != "bad signature" {
		t.Fatalf("unsigned member signed: %+v", r)
	}

	key := makeEvent(before.State, v.GroupID, "add", v.SenderID, addPayload(b.ID, b.PublicKey, v.Chain.SigningKeyB), keys["a"])
	after := verifyChain(v.GroupID, []signedEvent{start, admin, key})

	if !after.OK || after.State.Members[1].SigningKey != v.Chain.SigningKeyB {
		t.Fatalf("signing key not given: %+v", after)
	}

	again := makeEvent(after.State, v.GroupID, "add", v.SenderID, addPayload(b.ID, b.PublicKey, v.Chain.SigningKeyC), keys["a"])

	if r := verifyChain(v.GroupID, []signedEvent{start, admin, key, again}); r.OK || r.Reason != "already a member" {
		t.Fatalf("signing key replaced: %+v", r)
	}
}
