package quota

import (
	"strings"
	"testing"
	"time"
)

func TestDecodeRequestAcceptsHelloRefreshAndShutdown(t *testing.T) {
	hello, err := DecodeRequest([]byte(`{"v":1,"op":"hello"}`))
	if err != nil || hello.Op != "hello" || hello.V != 1 {
		t.Fatalf("hello = %+v, %v", hello, err)
	}
	one, err := DecodeRequest([]byte(`{"v":1,"op":"refresh","id":"claude"}`))
	if err != nil || one.ID != "claude" {
		t.Fatalf("refresh = %+v, %v", one, err)
	}
	all, err := DecodeRequest([]byte(`{"v":1,"op":"refresh","id":"all"}`))
	if err != nil || all.ID != "all" {
		t.Fatalf("refresh all = %+v, %v", all, err)
	}
	bye, err := DecodeRequest([]byte(`{"v":1,"op":"shutdown"}`))
	if err != nil || bye.Op != "shutdown" {
		t.Fatalf("shutdown = %+v, %v", bye, err)
	}
	if _, err := DecodeRequest([]byte(`{"v":2,"op":"hello"}`)); err == nil {
		t.Fatal("version 2 accepted")
	}
	if _, err := DecodeRequest([]byte(`{"v":1,"op":"poke"}`)); err == nil {
		t.Fatal("unknown op accepted")
	}
	if _, err := DecodeRequest([]byte(`{"v":1,"op":"refresh"}`)); err == nil {
		t.Fatal("refresh without id accepted")
	}
	if _, err := DecodeRequest([]byte(`{"v":1,"op":"refresh","id":"nope"}`)); err == nil {
		t.Fatal("unknown agent accepted")
	}
}

func TestEncodeSnapshotOmitsZeroTimesAndKeepsZeroUsed(t *testing.T) {
	used := 0.0
	ev := ServiceEvent{V: 1, Op: "snapshot", Readings: []ServiceAgent{{
		ID: "claude", State: "ok", Busy: false, Used: &used,
		Reset5h: time.Date(2026, 10, 22, 12, 0, 0, 0, time.UTC),
	}}}
	raw, err := EncodeEvent(ev)
	if err != nil {
		t.Fatal(err)
	}
	text := string(raw)
	if !strings.Contains(text, `"used":0`) || strings.Contains(text, "observedAt") {
		t.Fatalf("encoding = %s", text)
	}
	if strings.Contains(text, "\n") {
		t.Fatal("encoder added a newline")
	}
}

func TestSnapshotCarriesHelpNotSecrets(t *testing.T) {
	changed := make(chan struct{}, 4)
	p := NewPoller(
		func(id string) Reading { return Fail("Sign-in expired.") },
		func(id string) bool { return true },
		func() { changed <- struct{}{} },
	)
	s := NewService(p)
	s.Handle(`{"v":1,"op":"refresh","id":"devin"}`)
	select {
	case <-changed:
	case <-time.After(5 * time.Second):
		t.Fatal("no change was said")
	}

	raw, err := EncodeEvent(s.Snapshot())
	if err != nil {
		t.Fatal(err)
	}
	line := string(raw)
	// A failed reading sends both the reason and its recovery hint: the
	// client's detail block needs the pair to render the review-focus state.
	if !strings.Contains(line, `"err":"Sign-in expired."`) {
		t.Fatalf("no err in %s", line)
	}
	if !strings.Contains(line, `"help":"Open Devin to renew its sign-in, then choose Refresh."`) {
		t.Fatalf("no help in %s", line)
	}
	for _, secret := range []string{"token", "apiKey", "password", "credential"} {
		if strings.Contains(line, secret) {
			t.Fatalf("snapshot leaks %q: %s", secret, line)
		}
	}
}
func TestEncodeSnapshotCarriesResetCreditsContract(t *testing.T) {
	expires := time.Date(2026, 10, 23, 2, 0, 0, 0, time.FixedZone("UTC+2", 2*60*60))
	ev := ServiceEvent{V: ServiceVersion, Op: "snapshot", Readings: []ServiceAgent{{
		ID: "claude",
		ResetCredits: &ResetCredits{
			Status: ResetCreditsAvailable,
			Grants: []ResetCreditGrant{{Kind: ResetCreditWeekly, Count: 2, ExpiresAt: expires}},
		},
	}}}
	raw, err := EncodeEvent(ev)
	if err != nil {
		t.Fatal(err)
	}
	want := `"resetCredits":{"status":"available","grants":[{"kind":"weekly","count":2,"expiresAt":"2026-10-23T00:00:00Z"}]}`
	if !strings.Contains(string(raw), want) {
		t.Fatalf("reset credits wire value missing: %s", raw)
	}
}

func TestEncodeSnapshotNormalizesResetObservationTime(t *testing.T) {
	observed := time.Date(2026, 10, 23, 2, 0, 0, 0, time.FixedZone("UTC+2", 2*60*60))
	ev := ServiceEvent{V: ServiceVersion, Op: "snapshot", Readings: []ServiceAgent{{
		ID: "claude", ResetCredits: &ResetCredits{Status: ResetCreditsStale, ObservedAt: observed},
	}}}
	raw, err := EncodeEvent(ev)
	if err != nil || !strings.Contains(string(raw), `"observedAt":"2026-10-23T00:00:00Z"`) {
		t.Fatalf("reset observation time is not UTC: %s, %v", raw, err)
	}
}
func TestStaleClaudeSnapshotDoesNotExposeAccountScopedCredits(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	used := 10.0
	p := NewPoller(func(string) Reading { return Fail("offline") }, func(string) bool { return true }, func() {})
	p.book.Finished("claude", Reading{
		Used:    &used,
		Details: []Detail{{Label: "5h", Value: "10% used"}, {Label: "Banked resets", Value: "1 available"}},
		ResetCredits: &ResetCredits{
			Status: ResetCreditsAvailable,
			Grants: []ResetCreditGrant{{Kind: ResetCreditWeekly, Count: 1}},
		},
	}, true, now)
	p.book.Finished("claude", Fail("offline"), true, now.Add(time.Minute))
	s := NewService(p)
	got := findAgent(t, s.Snapshot(), "claude")
	if got.State != "stale" || got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsUnavailable {
		t.Fatalf("stale Claude reset credits = %#v", got.ResetCredits)
	}
	for _, detail := range got.Details {
		if detail.Label == "Banked resets" {
			t.Fatalf("stale Claude response leaked previous account's reset detail: %#v", got.Details)
		}
	}
}
