package main

// Who is in a group, signed: the same events and rules as
// apps/mobile-web/src/crypto/group-chain.ts (see the description there; keep
// them in step, shared/test-vectors/crypto-vectors.json checks both). Keys
// are wrapped only for members this chain proves, with the keys written in
// it, so the server cannot add a member of its own.

import (
	"crypto/sha256"
	"encoding/base64"
	"regexp"
	"strconv"
	"strings"
)

const groupEventPrefix = "ostrich/v1 group event"

var (
	chainUUID = regexp.MustCompile(`^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`)
	chainKey  = regexp.MustCompile(`^[A-Za-z0-9+/]{43}=$`)
	// Or "" for a signing key not set up yet (an older app).
	chainSigningKey = regexp.MustCompile(`^([A-Za-z0-9+/]{43}=)?$`)
	chainSeq        = regexp.MustCompile(`^(0|[1-9][0-9]{0,8})$`)
)

type chainMember struct {
	ID         string `json:"id"`
	Role       string `json:"role"`
	PublicKey  string `json:"publicKey"`
	SigningKey string `json:"signingKey"`
}

// signedEvent is as stored and sent: the signed text and its signature.
type signedEvent struct {
	Seq  int    `json:"seq"`
	Body string `json:"body"`
	Sig  string `json:"sig"`
}

type chainState struct {
	// The next event's seq and prev.
	Seq  int
	Head string
	// In order of joining.
	Members []chainMember
}

func eventHash(event signedEvent) string {
	data := []byte(event.Body)

	if event.Sig != "" {
		sig, _ := base64.StdEncoding.DecodeString(event.Sig)
		data = append(data, sig...)
	}

	sum := sha256.Sum256(data)

	return base64.StdEncoding.EncodeToString(sum[:])
}

func startPayload(members []chainMember) string {
	parts := make([]string, len(members))

	for i, m := range members {
		parts[i] = strings.ToLower(m.ID) + "," + m.Role + "," + m.PublicKey + "," + m.SigningKey
	}

	return strings.Join(parts, ";")
}

func addPayload(id, publicKey, signingKey string) string {
	return strings.ToLower(id) + "," + publicKey + "," + signingKey
}

func rolePayload(id, role string) string { return strings.ToLower(id) + "," + role }

// goneEvent is the server's unsigned "gone" (here for tests).
func goneEvent(state *chainState, chatID, actorID string) signedEvent {
	body := strings.Join([]string{groupEventPrefix, strings.ToLower(chatID), strconv.Itoa(state.Seq), state.Head, "gone", strings.ToLower(actorID), ""}, "\n")

	return signedEvent{Seq: state.Seq, Body: body}
}

// makeEvent is the next event, signed with the actor's private key.
func makeEvent(state *chainState, chatID, kind, actorID, payload string, privateKey []byte) signedEvent {
	seq, head := 0, ""

	if state != nil {
		seq, head = state.Seq, state.Head
	}

	body := strings.Join([]string{groupEventPrefix, strings.ToLower(chatID), strconv.Itoa(seq), head, kind, strings.ToLower(actorID), payload}, "\n")

	return signedEvent{Seq: seq, Body: body, Sig: signWith(privateKey, []byte(body))}
}

type parsedEvent struct {
	chat, prev, kind, actor, payload string
	seq                              int
}

func parseEvent(body string) (parsedEvent, bool) {
	f := strings.Split(body, "\n")

	if len(f) != 7 || f[0] != groupEventPrefix || !chainSeq.MatchString(f[2]) || !chainUUID.MatchString(f[5]) {
		return parsedEvent{}, false
	}

	switch f[4] {
	case "start", "add", "remove", "role", "gone":
	default:
		return parsedEvent{}, false
	}

	seq, _ := strconv.Atoi(f[2])

	return parsedEvent{chat: f[1], seq: seq, prev: f[3], kind: f[4], actor: f[5], payload: f[6]}, true
}

func parseChainMember(text string, withRole bool) (chainMember, bool) {
	p := strings.Split(text, ",")

	if withRole != (len(p) == 4) || len(p) < 3 || len(p) > 4 {
		return chainMember{}, false
	}

	if !withRole {
		p = []string{p[0], "member", p[1], p[2]}
	}

	if !chainUUID.MatchString(p[0]) || (p[1] != "owner" && p[1] != "admin" && p[1] != "member") ||
		!chainKey.MatchString(p[2]) || !chainSigningKey.MatchString(p[3]) {
		return chainMember{}, false
	}

	return chainMember{ID: p[0], Role: p[1], PublicKey: p[2], SigningKey: p[3]}, true
}

// handOver: the owner left, the first admin to have joined becomes the
// owner, else the first member.
func handOver(members []chainMember) []chainMember {
	heir := 0

	for i, m := range members {
		if m.Role == "admin" {
			heir = i
			break
		}
	}

	out := append([]chainMember{}, members...)
	out[heir].Role = "owner"

	return out
}

func findMember(members []chainMember, id string) int {
	for i, m := range members {
		if m.ID == id {
			return i
		}
	}

	return -1
}

// applyEvent returns the new state, or why the event is refused.
func applyEvent(state *chainState, chatID string, event signedEvent) (*chainState, string) {
	e, ok := parseEvent(event.Body)
	if !ok {
		return nil, "malformed event"
	}

	seq, head := 0, ""

	if state != nil {
		seq, head = state.Seq, state.Head
	}

	if e.chat != strings.ToLower(chatID) || e.seq != event.Seq || e.seq != seq || e.prev != head {
		return nil, "event out of place"
	}

	next := func(members []chainMember) (*chainState, string) {
		return &chainState{Seq: e.seq + 1, Head: eventHash(event), Members: members}, ""
	}

	if e.kind == "start" {
		if state != nil {
			return nil, "second start"
		}

		var members []chainMember
		seen := map[string]bool{}
		owners := 0

		for _, text := range strings.Split(e.payload, ";") {
			m, ok := parseChainMember(text, true)
			if !ok || seen[m.ID] {
				return nil, "malformed members"
			}

			seen[m.ID] = true

			if m.Role == "owner" {
				owners++
			}

			members = append(members, m)
		}

		actor := findMember(members, e.actor)

		if owners != 1 || actor < 0 || members[actor].Role == "member" {
			return nil, "start not by the owner or an admin"
		}

		if !signatureValid(members[actor].SigningKey, []byte(event.Body), event.Sig) {
			return nil, "bad signature"
		}

		return next(members)
	}

	if state == nil {
		return nil, "no start"
	}

	ai := findMember(state.Members, e.actor)
	if ai < 0 {
		return nil, "actor not a member"
	}

	actor := state.Members[ai]

	if e.kind == "gone" {
		// The server's: it only takes access away.
		if event.Sig != "" || e.payload != "" {
			return nil, "malformed event"
		}
	} else if !signatureValid(actor.SigningKey, []byte(event.Body), event.Sig) {
		return nil, "bad signature"
	}

	without := func(i int) []chainMember {
		return append(append([]chainMember{}, state.Members[:i]...), state.Members[i+1:]...)
	}

	switch e.kind {
	case "gone":
		rest := without(ai)

		if actor.Role == "owner" && len(rest) > 0 {
			rest = handOver(rest)
		}

		return next(rest)

	case "add":
		added, ok := parseChainMember(e.payload, false)
		if !ok {
			return nil, "malformed member"
		}

		if actor.Role == "member" {
			return nil, "add not by an admin"
		}

		ki := findMember(state.Members, added.ID)

		if ki < 0 {
			return next(append(append([]chainMember{}, state.Members...), added))
		}

		// A signing key for a member who had none.
		known := state.Members[ki]

		if known.SigningKey != "" || known.PublicKey != added.PublicKey || added.SigningKey == "" {
			return nil, "already a member"
		}

		members := append([]chainMember{}, state.Members...)
		members[ki].SigningKey = added.SigningKey

		return next(members)

	case "remove":
		ti := findMember(state.Members, e.payload)

		if ti < 0 || ti == ai {
			return nil, "remove of a non-member"
		}

		if !(actor.Role == "owner" || (actor.Role == "admin" && state.Members[ti].Role == "member")) {
			return nil, "remove not allowed"
		}

		return next(without(ti))

	case "role":
		if actor.Role != "owner" {
			return nil, "role not by the owner"
		}

		id, role, _ := strings.Cut(e.payload, ",")
		ti := findMember(state.Members, id)

		if ti < 0 || state.Members[ti].Role == "owner" || (role != "admin" && role != "member") || e.payload != id+","+role {
			return nil, "malformed role"
		}

		members := append([]chainMember{}, state.Members...)
		members[ti].Role = role

		return next(members)
	}

	return nil, "malformed event"
}

// chainResult: the verified state, or why and where it failed with the
// state before the first bad event (nothing may be wrapped for it).
type chainResult struct {
	State  *chainState
	OK     bool
	Reason string
	Seq    int
}

func verifyChain(chatID string, events []signedEvent) chainResult {
	var state *chainState

	for _, event := range events {
		next, reason := applyEvent(state, chatID, event)
		if reason != "" {
			return chainResult{State: state, Reason: reason, Seq: event.Seq}
		}

		state = next
	}

	if state == nil {
		return chainResult{Reason: "no start"}
	}

	return chainResult{State: state, OK: true}
}
