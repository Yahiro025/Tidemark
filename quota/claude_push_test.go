package quota

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

var pushNow = time.Date(2026, 11, 18, 10, 0, 0, 0, time.UTC)

// pushFolder is one Claude config folder: the sign-in file and the global config side by side.
// Every mtime is set explicitly, so each case is deterministic.
type pushFolder struct {
	t          *testing.T
	credsPath  string
	configPath string
}

// newPushFolder points CLAUDE_CONFIG_DIR at a temp folder, so nothing real is read.
func newPushFolder(t *testing.T) pushFolder {
	t.Helper()
	dir := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", dir)
	return pushFolder{t: t, credsPath: filepath.Join(dir, ".credentials.json"), configPath: filepath.Join(dir, ".claude.json")}
}

func writeAtTime(t *testing.T, path, body string, mod time.Time) {
	t.Helper()
	if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(path, mod, mod); err != nil {
		t.Fatal(err)
	}
}

func (f pushFolder) signIn(token string, mod time.Time) {
	f.t.Helper()
	writeAtTime(f.t, f.credsPath, credsBody(token), mod)
}

func (f pushFolder) config(c pushCache, mod time.Time) {
	f.t.Helper()
	writeAtTime(f.t, f.configPath, c.body(), mod)
}

func credsBody(token string) string {
	return fmt.Sprintf(`{"claudeAiOauth":{"accessToken":%q,"subscriptionType":"pro"}}`, token)
}

// pushCache is the global config's account and the usage cache Claude Code wrote beside it. An
// empty account leaves that key out of the file.
type pushCache struct {
	oauthAccount string
	cacheAccount string
	fetchedAt    time.Time
	fiveUsed     float64
	weekUsed     float64
	fable        bool
	noWindows    bool
}

func (c pushCache) body() string {
	oauth := `{}`
	if c.oauthAccount != "" {
		oauth = fmt.Sprintf(`{"accountUuid":%q,"organizationType":"claude_pro"}`, c.oauthAccount)
	}
	account := ""
	if c.cacheAccount != "" {
		account = fmt.Sprintf(`"accountUuid":%q,`, c.cacheAccount)
	}
	reset := pushNow.Add(time.Hour).Format(time.RFC3339)
	windows := fmt.Sprintf(`"five_hour":{"utilization":%g,"resets_at":%q},"seven_day":{"utilization":%g,"resets_at":%q}`,
		c.fiveUsed, reset, c.weekUsed, reset)
	if c.noWindows {
		windows = `"limits":[]`
	}
	if c.fable {
		windows += fmt.Sprintf(`,"limits":[{"kind":"weekly_scoped","group":"weekly","percent":57,"resets_at":%q,"scope":{"model":{"id":null,"display_name":"Fable"}}}]`,
			pushNow.Add(72*time.Hour).Format(time.RFC3339))
	}
	return fmt.Sprintf(`{"oauthAccount":%s,"cachedUsageUtilization":{"fetchedAtMs":%d,%s"utilization":{%s}}}`,
		oauth, c.fetchedAt.UnixMilli(), account, windows)
}

// boundCache is what Claude Code writes for the signed-in account a minute ago.
func boundCache(account string) pushCache {
	return pushCache{oauthAccount: account, cacheAccount: account, fetchedAt: pushNow.Add(-time.Minute), fiveUsed: 4, weekUsed: 8, fable: true}
}

// cacheAt is the cache Claude Code wrote for account at fetched, with the week window at used.
func cacheAt(account string, fetched time.Time, used float64) pushCache {
	return pushCache{oauthAccount: account, cacheAccount: account, fetchedAt: fetched, weekUsed: used}
}

// newWatchPoller fails the test if a provider is read: a config push must never start a read.
func newWatchPoller(t *testing.T, visible bool, changes *atomic.Int32) *Poller {
	t.Helper()
	return NewPoller(func(id string) Reading {
		t.Errorf("provider %s was read; a config push must not start a read", id)
		return Fail("unexpected read")
	}, func(string) bool { return visible }, func() { changes.Add(1) })
}

func hasDetail(r Reading, label string) bool {
	for _, d := range r.Details {
		if d.Label == label {
			return true
		}
	}
	return false
}

func TestClaudeConfigPushAcceptsOnlyAFreshCacheBoundToTheSignedInAccount(t *testing.T) {
	bound := boundCache("acct-a")
	other := bound
	other.cacheAccount = "acct-b"
	caseOff := bound
	caseOff.cacheAccount = "ACCT-A"
	noCacheAccount := bound
	noCacheAccount.cacheAccount = ""
	noConfigAccount := bound
	noConfigAccount.oauthAccount = ""
	stale := bound
	stale.fetchedAt = pushNow.Add(-claudeSnapshotFresh - time.Second)
	future := bound
	future.fetchedAt = pushNow.Add(31 * time.Second)
	noFetchTime := bound
	noFetchTime.fetchedAt = time.Time{}
	noWindows := bound
	noWindows.noWindows = true
	noWindows.fable = false
	earlier := pushNow.Add(-time.Hour)
	tests := []struct {
		name     string
		cache    pushCache
		signedIn time.Time
		noSignIn bool
		want     claudeConfigOutcome
	}{
		{"bound and fresh", bound, earlier, false, claudeConfigVerified},
		{"cache names another account", other, earlier, false, claudeConfigIneligible},
		{"account differs only by case", caseOff, earlier, false, claudeConfigIneligible},
		{"cache has no account", noCacheAccount, earlier, false, claudeConfigIneligible},
		{"config has no account", noConfigAccount, earlier, false, claudeConfigIneligible},
		{"fetched more than five minutes ago", stale, earlier, false, claudeConfigIneligible},
		{"fetched in the future", future, earlier, false, claudeConfigIneligible},
		{"no fetch time", noFetchTime, earlier, false, claudeConfigIneligible},
		{"fetched before the sign-in was written", bound, pushNow.Add(-30 * time.Second), false, claudeConfigIneligible},
		{"no usage windows", noWindows, earlier, false, claudeConfigIneligible},
		{"signed out", bound, earlier, true, claudeConfigIneligible},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			f := newPushFolder(t)
			if !tc.noSignIn {
				f.signIn("token-a", tc.signedIn)
			}
			f.config(tc.cache, pushNow.Add(-time.Minute))
			got, outcome := claudeConfigPush(pushNow, readClaudeCredentials)
			if outcome != tc.want {
				t.Fatalf("outcome = %v, want %v (reading %#v)", outcome, tc.want, got)
			}
			if tc.want != claudeConfigVerified {
				return
			}
			if !got.ObservedAt.Equal(tc.cache.fetchedAt) {
				t.Fatalf("ObservedAt = %v, want the cache's own time %v", got.ObservedAt, tc.cache.fetchedAt)
			}
			if got.Used == nil || *got.Used != 8 || got.Plan != "Pro" {
				t.Fatalf("reading = %#v; want week 8%% on Pro", got)
			}
			if hasDetail(got, "Weekly · Fable") != tc.cache.fable {
				t.Fatalf("Fable row present = %v, want %v", !tc.cache.fable, tc.cache.fable)
			}
		})
	}
}

func TestClaudeConfigPushReadsOnlyTheActiveConfig(t *testing.T) {
	f := newPushFolder(t)
	f.signIn("token-a", pushNow.Add(-time.Hour))
	// A backup holding a bound, fresh cache never stands in for a missing active config.
	backups := filepath.Join(filepath.Dir(f.configPath), "backups")
	if err := os.MkdirAll(backups, 0o700); err != nil {
		t.Fatal(err)
	}
	writeAtTime(t, filepath.Join(backups, ".claude.json.backup.1"), boundCache("acct-a").body(), pushNow.Add(-time.Minute))
	if _, outcome := claudeConfigPush(pushNow, readClaudeCredentials); outcome != claudeConfigIneligible {
		t.Fatalf("a backup supplied the reading: outcome %v", outcome)
	}
	// With CLAUDE_CONFIG_DIR set, the main config under the user's home is not a fallback.
	userHome := t.TempDir()
	t.Setenv("USERPROFILE", userHome)
	t.Setenv("HOME", userHome)
	writeAtTime(t, filepath.Join(userHome, ".claude.json"), boundCache("acct-a").body(), pushNow.Add(-time.Minute))
	if _, outcome := claudeConfigPush(pushNow, readClaudeCredentials); outcome != claudeConfigIneligible {
		t.Fatalf("the home config stood in for CLAUDE_CONFIG_DIR: outcome %v", outcome)
	}
}

func TestClaudeConfigPushUsesTheMainConfigWhenConfigDirIsUnset(t *testing.T) {
	userHome := t.TempDir()
	t.Setenv("USERPROFILE", userHome)
	t.Setenv("HOME", userHome)
	t.Setenv("CLAUDE_CONFIG_DIR", "")
	if err := os.MkdirAll(filepath.Join(userHome, ".claude"), 0o700); err != nil {
		t.Fatal(err)
	}
	writeAtTime(t, filepath.Join(userHome, ".claude", ".credentials.json"), credsBody("token-a"), pushNow.Add(-time.Hour))
	writeAtTime(t, filepath.Join(userHome, ".claude.json"), boundCache("acct-a").body(), pushNow.Add(-time.Minute))
	if _, outcome := claudeConfigPush(pushNow, readClaudeCredentials); outcome != claudeConfigVerified {
		t.Fatalf("outcome = %v, want verified from ~/.claude.json", outcome)
	}
}

func TestClaudeConfigPushRetriesWhenTheSignInChangesDuringTheRead(t *testing.T) {
	f := newPushFolder(t)
	f.signIn("token-a", pushNow.Add(-time.Hour))
	f.config(boundCache("acct-a"), pushNow.Add(-time.Minute))
	reads := 0
	switching := func() ([]byte, error) {
		reads++
		if reads == 1 {
			return []byte(credsBody("token-a")), nil
		}
		return []byte(credsBody("token-b")), nil
	}
	if _, outcome := claudeConfigPush(pushNow, switching); outcome != claudeConfigRetry {
		t.Fatalf("outcome = %v, want retry after a sign-in change", outcome)
	}
	// The switch completes: the sign-in and the config both name account B, and the read is stable.
	f.signIn("token-b", pushNow.Add(-2*time.Minute))
	f.config(boundCache("acct-b"), pushNow.Add(-20*time.Second))
	settled := func() ([]byte, error) { return []byte(credsBody("token-b")), nil }
	if _, outcome := claudeConfigPush(pushNow, settled); outcome != claudeConfigVerified {
		t.Fatalf("outcome = %v after the switch settled, want verified", outcome)
	}
}

func TestClaudeConfigPushCarriesOnlyTheSignInsOwnVerifiedGrants(t *testing.T) {
	f := newPushFolder(t)
	verifiedAt := pushNow.Add(-2 * time.Minute)
	fiveReset, weekReset := pushNow.Add(time.Hour), pushNow.Add(48*time.Hour)
	live := Reading{
		ObservedAt: verifiedAt,
		Windows:    []Window{{Label: "5h", Used: 10}, {Label: "week", Used: 20}},
		Details: []Detail{
			percentDetail("5h", 10, &fiveReset),
			percentDetail("week", 20, &weekReset),
		},
		ResetCredits: &ResetCredits{Status: ResetCreditsAvailable, ObservedAt: verifiedAt,
			Grants: []ResetCreditGrant{{Kind: ResetCreditWeekly, Count: 2, ExpiresAt: pushNow.Add(72 * time.Hour)}}},
	}
	if !recordClaudeResetHistory(claudeCredentialIdentity(credsBody("grants-a")), live, verifiedAt) {
		t.Fatal("verified live observation was not recorded")
	}
	f.signIn("grants-a", pushNow.Add(-time.Hour))
	f.config(boundCache("acct-a"), pushNow.Add(-time.Minute))
	got, outcome := claudeConfigPush(pushNow, readClaudeCredentials)
	if outcome != claudeConfigVerified || got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsAvailable ||
		!got.ResetCredits.ObservedAt.Equal(verifiedAt) || len(got.ResetCredits.Grants) != 1 || got.ResetCredits.Grants[0].Count != 2 {
		t.Fatalf("grants = %#v, %v; want the grants at their own verified time", got.ResetCredits, outcome)
	}
	// Another sign-in in the same folder, bound to its own account, has no history: no grants,
	// and the reason is kept rather than the field left nil.
	f.signIn("grants-b", pushNow.Add(-time.Hour))
	f.config(boundCache("acct-b"), pushNow.Add(-30*time.Second))
	got, outcome = claudeConfigPush(pushNow, readClaudeCredentials)
	if outcome != claudeConfigVerified || got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsUnavailable ||
		len(got.ResetCredits.Grants) != 0 || got.ResetCredits.Reason == "" {
		t.Fatalf("other sign-in received grants: %#v, %v", got.ResetCredits, outcome)
	}
}

func TestStatuslineSnapshotIsNeverPushedAcrossASignInChange(t *testing.T) {
	f := newPushFolder(t)
	f.signIn("switch-a", pushNow.Add(-2*time.Hour))
	// Account A's session reports 88% and keeps running after the switch.
	if !CaptureClaudeSnapshot(snapshotInput("delayed", 88, pushNow.Add(time.Hour).Unix(), pushNow.Add(48*time.Hour).Unix(), "1"), pushNow.Add(-time.Minute)) {
		t.Fatal("statusline snapshot was not stored")
	}
	// The folder now holds account B, whose own cache says 12%.
	f.signIn("switch-b", pushNow.Add(-time.Hour))
	f.config(cacheAt("acct-b", pushNow.Add(-time.Minute), 12), pushNow.Add(-time.Minute))
	got, outcome := claudeConfigPush(pushNow, readClaudeCredentials)
	if outcome != claudeConfigVerified || got.Used == nil || *got.Used != 12 {
		t.Fatalf("pushed %v %#v; want account B's 12%%", outcome, got)
	}
	// With no cache for B, A's snapshot still is not pushed.
	writeAtTime(t, f.configPath, `{"oauthAccount":{"accountUuid":"acct-b"}}`, pushNow.Add(-time.Minute))
	if _, outcome := claudeConfigPush(pushNow, readClaudeCredentials); outcome != claudeConfigIneligible {
		t.Fatalf("outcome = %v; account A's snapshot must not be pushed", outcome)
	}
}

func TestClaudeConfigPushRefusesAConfigOverTheReadCap(t *testing.T) {
	f := newPushFolder(t)
	f.signIn("token-a", pushNow.Add(-time.Hour))
	padded := boundCache("acct-a").body() + strings.Repeat(" ", claudeConfigMaxBytes)
	writeAtTime(t, f.configPath, padded, pushNow.Add(-time.Minute))
	if _, outcome := claudeConfigPush(pushNow, readClaudeCredentials); outcome != claudeConfigIneligible {
		t.Fatalf("outcome = %v, want ineligible for an oversized config (not a retry)", outcome)
	}
}

func TestClaudeConfigWatchRetriesAnIncompleteWriteThenWaitsForAChange(t *testing.T) {
	f := newPushFolder(t)
	f.signIn("token-a", pushNow.Add(-time.Hour))
	writeAtTime(t, f.configPath, `{"oauthAccount":{"accountUuid":"acct-a"`, pushNow.Add(-time.Minute)) // cut off mid-write
	var changes atomic.Int32
	p := newWatchPoller(t, true, &changes)
	reads := 0
	w := &claudeConfigWatch{p: p, read: func(now time.Time) (Reading, claudeConfigOutcome) {
		reads++
		return claudeConfigPush(now, readClaudeCredentials)
	}}
	for i := 0; i < claudeConfigRetries; i++ {
		w.tick(pushNow)
	}
	if reads != claudeConfigRetries {
		t.Fatalf("reads = %d, want %d attempts", reads, claudeConfigRetries)
	}
	w.tick(pushNow)
	if reads != claudeConfigRetries {
		t.Fatalf("reads = %d after the retry budget; an unchanged file must not be re-read", reads)
	}
	// Claude Code finishes the write; the completed file is read on the next change.
	f.config(boundCache("acct-a"), pushNow.Add(-30*time.Second))
	w.tick(pushNow)
	if changes.Load() != 1 || reads != claudeConfigRetries+1 {
		t.Fatalf("changes = %d, reads = %d; want the completed cache published", changes.Load(), reads)
	}
}

func TestClaudeConfigWatchPublishesOnlyNewerVerifiedCaches(t *testing.T) {
	f := newPushFolder(t)
	f.signIn("token-a", pushNow.Add(-2*time.Hour))
	fetched := pushNow.Add(-2 * time.Minute)
	f.config(cacheAt("acct-a", fetched, 40), pushNow.Add(-2*time.Minute))
	var changes atomic.Int32
	p := newWatchPoller(t, true, &changes)
	reads := 0
	w := &claudeConfigWatch{p: p, read: func(now time.Time) (Reading, claudeConfigOutcome) {
		reads++
		return claudeConfigPush(now, readClaudeCredentials)
	}}

	w.tick(pushNow)
	if changes.Load() != 1 {
		t.Fatalf("changes = %d after the first verified cache, want 1", changes.Load())
	}
	if st, r, _, _ := p.Display(ItemClaude); st != OK || *r.Used != 40 {
		t.Fatalf("displayed %v %#v; want OK 40%%", st, r)
	}
	if _, at, ok := p.LastGoodAt(ItemClaude); !ok || !at.Equal(fetched) {
		t.Fatalf("last good at %v, want the cache's own time %v", at, fetched)
	}

	w.tick(pushNow) // nothing changed on disk: no read
	if reads != 1 {
		t.Fatalf("reads = %d with unchanged files, want 1", reads)
	}

	// Claude Code rewrites the same observation with a new file time: nothing moves.
	f.config(cacheAt("acct-a", fetched, 40), pushNow.Add(-90*time.Second))
	w.tick(pushNow)
	if changes.Load() != 1 || reads != 2 {
		t.Fatalf("a redraw raised a change: changes = %d, reads = %d", changes.Load(), reads)
	}

	// A newer cache moves the widget.
	f.config(cacheAt("acct-a", pushNow.Add(-30*time.Second), 45), pushNow.Add(-30*time.Second))
	w.tick(pushNow)
	if changes.Load() != 2 {
		t.Fatalf("changes = %d after a newer cache, want 2", changes.Load())
	}
	if st, r, _, _ := p.Display(ItemClaude); st != OK || *r.Used != 45 {
		t.Fatalf("displayed %v %#v; want OK 45%%", st, r)
	}

	// An older cache written later does not move it back.
	f.config(cacheAt("acct-a", pushNow.Add(-3*time.Minute), 99), pushNow.Add(-20*time.Second))
	w.tick(pushNow)
	if changes.Load() != 2 {
		t.Fatalf("changes = %d after an older cache, want still 2", changes.Load())
	}
	if st, r, _, _ := p.Display(ItemClaude); st != OK || *r.Used != 45 {
		t.Fatalf("an older cache moved the widget: %v %#v", st, r)
	}
}

func TestClaudeConfigWatchHonorsVisibilityAndStopsOnClose(t *testing.T) {
	f := newPushFolder(t)
	f.signIn("token-a", pushNow.Add(-2*time.Hour))
	f.config(cacheAt("acct-a", pushNow.Add(-time.Minute), 60), pushNow.Add(-time.Minute))
	var changes atomic.Int32
	p := newWatchPoller(t, false, &changes)
	w := &claudeConfigWatch{p: p, read: func(now time.Time) (Reading, claudeConfigOutcome) {
		return claudeConfigPush(now, readClaudeCredentials)
	}}
	w.tick(pushNow)
	if changes.Load() != 0 {
		t.Fatal("hidden Claude published a cache")
	}
	if st, _, _, _ := p.Display(ItemClaude); st != Waiting {
		t.Fatalf("hidden Claude state = %v, want Waiting", st)
	}
	stop, done := make(chan struct{}), make(chan struct{})
	go func() {
		WatchClaudeConfig(p, stop)
		close(done)
	}()
	close(stop)
	<-done
}

func TestObservedReadingNeverMovesBackOrTouchesSchedule(t *testing.T) {
	t0 := time.Date(2026, 11, 18, 10, 0, 0, 0, time.UTC)
	reading := func(at time.Time, used float64) Reading {
		r := newReading(used, "reading")
		r.ObservedAt = at
		return r
	}
	b := NewBook()
	b.Refresh([]string{ItemClaude}, true, t0) // a live read starts at t0
	next := b.next[ItemClaude]
	if !b.Observed(ItemClaude, reading(t0.Add(10*time.Second), 40), t0.Add(10*time.Second)) {
		t.Fatal("newer cached observation was not kept")
	}
	if b.Finished(ItemClaude, reading(t0, 30), true, t0.Add(20*time.Second)) {
		t.Fatal("slow live response dated before the shown observation moved the widget back")
	}
	if b.Busy(ItemClaude) {
		t.Fatal("finished read left the provider busy")
	}
	if g := b.good[ItemClaude].r; g.Used == nil || *g.Used != 40 {
		t.Fatalf("shown reading = %#v, want 40", g)
	}
	if b.next[ItemClaude] != next {
		t.Fatal("pushed observation moved the scheduled read")
	}
	if !b.Finished(ItemClaude, reading(t0.Add(15*time.Second), 45), true, t0.Add(25*time.Second)) {
		t.Fatal("newer live reading was not kept")
	}
	if b.Observed(ItemClaude, reading(t0.Add(12*time.Second), 99), t0.Add(26*time.Second)) {
		t.Fatal("older observation replaced a newer one")
	}
	// The ordering guard is Claude's alone: other providers still take what finishes last.
	if !b.Finished(ItemCopilot, reading(t0.Add(time.Minute), 10), true, t0) || !b.Finished(ItemCopilot, reading(t0, 11), true, t0) {
		t.Fatal("a non-Claude reading was dropped by the Claude ordering guard")
	}
}
