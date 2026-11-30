package quota

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"agent-quota/internal/core"
)

func TestClaudeResetHistoryStoresOnlyVerifiedFieldsAndFiltersExpiredGrants(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	identity := strings.Repeat("a", 64)
	scopeHash := claudeHash(claudeScope())
	cacheDir := filepath.Join(core.Support(), "claude-reset-history", scopeHash)
	t.Cleanup(func() { _ = os.RemoveAll(cacheDir) })

	five, week, fable := 62.0, 51.0, 57.0
	r := Reading{
		Used:       &five,
		Detail:     "private reading text",
		Plan:       "private plan",
		ObservedAt: now,
		Windows:    []Window{{Label: "5h", Used: five}, {Label: "week", Used: week}},
		Details: []Detail{
			{Label: "5h", ResetAt: now.Add(time.Hour)},
			{Label: "week", ResetAt: now.Add(48 * time.Hour)},
			{Label: "Weekly · Fable", Value: Custom(fable, 0) + "% used", ResetAt: now.Add(72 * time.Hour)},
		},
		ResetCredits: &ResetCredits{
			Status:     ResetCreditsAvailable,
			Reason:     "private reset reason",
			ObservedAt: now,
			Grants: []ResetCreditGrant{
				{Kind: ResetCreditSession, Count: 1, ExpiresAt: now.Add(2 * time.Hour)},
				{Kind: ResetCreditWeekly, Count: 2, ExpiresAt: now.Add(24 * time.Hour)},
			},
		},
	}
	if !recordClaudeResetHistory(identity, r, now) {
		t.Fatal("reset history was not stored")
	}
	data, err := os.ReadFile(claudeResetHistoryPath(scopeHash, identity))
	if err != nil {
		t.Fatal(err)
	}
	for _, secret := range []string{"private reading text", "private plan", "private reset reason"} {
		if strings.Contains(string(data), secret) {
			t.Fatalf("persisted private Reading string %q", secret)
		}
	}

	got, ok := claudeResetHistory(identity, now.Add(3*time.Hour))
	if !ok || got.Used == nil || *got.Used != five || got.ObservedAt != now {
		t.Fatalf("historical usage = %#v, %v", got, ok)
	}
	if got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsStale || !got.ResetCredits.ObservedAt.Equal(now) ||
		len(got.ResetCredits.Grants) != 1 || got.ResetCredits.Grants[0].Kind != ResetCreditWeekly || got.ResetCredits.Grants[0].Count != 2 {
		t.Fatalf("historical grants = %#v", got.ResetCredits)
	}
	if len(got.Windows) != 2 || len(got.Details) != 3 || got.Details[2].Label != "Weekly · Fable" ||
		got.Details[2].Value != Custom(fable, 0)+"% used" || !got.Reset5h.IsZero() {
		t.Fatalf("historical windows = %#v", got)
	}
	if _, ok := claudeResetHistory(strings.Repeat("b", 64), now.Add(3*time.Hour)); ok {
		t.Fatal("history crossed identities")
	}
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	if _, ok := claudeResetHistory(identity, now.Add(3*time.Hour)); ok {
		t.Fatal("history crossed Claude scopes")
	}
}

func TestClaudeResetHistoryAllowsInventoryWithoutUsage(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	identity := strings.Repeat("c", 64)
	scopeHash := claudeHash(claudeScope())
	cacheDir := filepath.Join(core.Support(), "claude-reset-history", scopeHash)
	t.Cleanup(func() { _ = os.RemoveAll(cacheDir) })

	r := Reading{ResetCredits: &ResetCredits{Status: ResetCreditsUnsupported, ObservedAt: now}}
	if !recordClaudeResetHistory(identity, r, now) {
		t.Fatal("unsupported reset inventory was not stored")
	}
	got, ok := claudeResetHistory(identity, now.Add(time.Minute))
	if !ok || got.Used != nil || len(got.Windows) != 0 || got.ResetCredits == nil ||
		got.ResetCredits.Status != ResetCreditsStale || !got.ResetCredits.ObservedAt.Equal(now) || len(got.ResetCredits.Grants) != 0 {
		t.Fatalf("usage-less historical inventory = %#v, %v", got, ok)
	}
	if recordClaudeResetHistory(strings.Repeat("C", 64), r, now) {
		t.Fatal("accepted non-lowercase identity")
	}
}

func TestClaudeResetHistorySurvivesProcessRestart(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	identity := strings.Repeat("d", 64)
	if os.Getenv("AGENTQUOTA_HISTORY_TEST_CHILD") == "1" {
		t.Setenv("AGENTQUOTA_DATA_DIR", os.Getenv("AGENTQUOTA_HISTORY_TEST_ROOT"))
		t.Setenv("CLAUDE_CONFIG_DIR", os.Getenv("AGENTQUOTA_HISTORY_TEST_HOME"))
		got, ok := claudeResetHistory(identity, now.Add(time.Minute))
		if !ok || got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsStale ||
			!got.ResetCredits.ObservedAt.Equal(now) || len(got.ResetCredits.Grants) != 1 || got.ResetCredits.Grants[0].Count != 1 {
			t.Fatalf("restart lost reset history: %#v, %v", got.ResetCredits, ok)
		}
		return
	}
	home, root := t.TempDir(), core.Support()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	used := 40.0
	r := Reading{
		Used: &used, Windows: []Window{{Label: "5h", Used: used}},
		Details: []Detail{{Label: "5h", ResetAt: now.Add(time.Hour)}},
		ResetCredits: &ResetCredits{Status: ResetCreditsAvailable, Grants: []ResetCreditGrant{{
			Kind: ResetCreditWeekly, Count: 1, ExpiresAt: now.Add(24 * time.Hour),
		}}},
	}
	if !recordClaudeResetHistory(identity, r, now) {
		t.Fatal("reset history was not stored")
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestClaudeResetHistorySurvivesProcessRestart$", "-test.count=1")
	cmd.Env = append(os.Environ(), "AGENTQUOTA_HISTORY_TEST_CHILD=1", "AGENTQUOTA_HISTORY_TEST_ROOT="+root, "AGENTQUOTA_HISTORY_TEST_HOME="+home)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("restart verification failed: %v\n%s", err, out)
	}
}
