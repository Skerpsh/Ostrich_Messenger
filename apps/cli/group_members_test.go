package main

// Contacts' two keys as remembered, and the server's messages about a
// group checked against its signed members.

import (
	"fmt"
	"testing"
)

func TestKnownKeysWithSigningKey(t *testing.T) {
	known := map[string]string{}

	if !rememberKeys(known, "u", "P", "") || known["u"] != "P" {
		t.Fatal("first sight not remembered")
	}

	// A signing key that comes later is added, the public key stays.
	if !rememberKeys(known, "u", "P", "S") || known["u"] != "P S" || knownPublic(known["u"]) != "P" {
		t.Fatalf("signing key not added: %q", known["u"])
	}

	cases := []struct {
		public, signing string
		changed         bool
	}{
		{"P", "S", false},
		{"P", "", false},
		{"P", "T", true},
		{"Q", "S", true},
	}

	for _, c := range cases {
		if got := peerKeyChanged(known, "u", c.public, c.signing); got != c.changed {
			t.Errorf("peerKeyChanged(%s, %s) = %v", c.public, c.signing, got)
		}
	}

	if rememberKeys(known, "u", "P", "T") || known["u"] != "P S" {
		t.Fatal("a changed signing key overwrote the known one")
	}
}

func TestSystemMessagesAgainstChain(t *testing.T) {
	v, _ := loadChainVectors(t)
	start, ok := parseEvent(v.Chain.Events[0].Body)

	if !ok || start.kind != "start" {
		t.Fatal("first vector event is not a start")
	}

	m := model{groupChains: map[string]chainInfo{
		v.GroupID: {status: "ok", events: v.Chain.Events},
		"broken":  {status: "broken"},
		"none":    {status: "none"},
	}}

	cases := []struct {
		chat, content string
		unsigned      bool
	}{
		{v.GroupID, `{"type":"created","seq":0}`, false},
		{v.GroupID, `{"type":"added","seq":0,"users":[{"id":"x"}]}`, true},
		{v.GroupID, `{"type":"created","seq":999}`, true},
		{v.GroupID, `{"type":"info"}`, false},
		{"broken", `{"type":"created","seq":0}`, true},
		{"none", `{"type":"created","seq":0}`, false},
		{"unknown", `{"type":"created","seq":0}`, false},
	}

	for _, c := range cases {
		if got := m.systemUnsigned(c.chat, c.content); got != c.unsigned {
			t.Errorf("systemUnsigned(%s, %s) = %v", c.chat, c.content, got)
		}
	}

	// Each later event names its target first in the payload.
	for _, event := range v.Chain.Events[1:] {
		parsed, _ := parseEvent(event.Body)
		kinds := map[string]string{"add": "added", "remove": "removed", "role": "role"}

		if kinds[parsed.kind] == "" {
			continue
		}

		content := fmt.Sprintf(`{"type":%q,"seq":%d,"users":[{"id":%q}]}`, kinds[parsed.kind], event.Seq, parsed.payload[:36])

		if m.systemUnsigned(v.GroupID, content) {
			t.Errorf("signed %s at %d taken as unsigned", parsed.kind, event.Seq)
		}
	}
}
