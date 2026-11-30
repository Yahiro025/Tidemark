package quota

import (
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"time"

	"agent-quota/internal/core"
	"agent-quota/internal/proc"
)

// claudeWatchPoll is how often the service stats Claude Code's two files. A stat is one
// syscall: no HTTP request, no process, and no handle held between ticks. Stat polling is used
// instead of a change-notification handle because Claude Code replaces these files by rename,
// which would end such a handle without an error.
const claudeWatchPoll = 500 * time.Millisecond

// claudeConfigRetries bounds the re-reads of a config that is incomplete, such as one Claude
// Code is still writing: four ticks, about 2 s. A file that stays broken waits for its next
// change instead of being re-read on every tick.
const claudeConfigRetries = 4

// claudeConfigMaxBytes caps one read of the global config so each change allocates a bounded
// amount. The config on this machine is about 200 KB.
const claudeConfigMaxBytes = 8 << 20

var errClaudeConfigUnusable = errors.New("Claude config is not a regular file within the read cap")

// claudeFileStamp names a file by its time and size. A write always changes one of them.
type claudeFileStamp struct {
	mod     int64
	size    int64
	present bool
}

// claudeWatchStamp is what the watcher compares between ticks: the active config and the
// sign-in file. A sign-in change with an unchanged config still re-runs the check.
type claudeWatchStamp struct {
	config      claudeFileStamp
	credentials claudeFileStamp
}

// claudeConfigOutcome is what one reading of the config cache found.
type claudeConfigOutcome int

const (
	// claudeConfigIneligible: nothing to show from the config now. Wait for the next change.
	claudeConfigIneligible claudeConfigOutcome = iota
	// claudeConfigVerified: the cache belongs to the signed-in account and is fresh.
	claudeConfigVerified
	// claudeConfigRetry: a read or parse failed, probably mid-write. Try again on the next tick.
	claudeConfigRetry
)

// WatchClaudeConfig pushes the usage Claude Code caches for the signed-in account to p until
// stop closes. Claude Code writes that cache itself, so the push costs no request. Statusline
// snapshots are never pushed: their session data names no account, so after a sign-in change
// they can describe the previous account.
func WatchClaudeConfig(p *Poller, stop <-chan struct{}) {
	w := &claudeConfigWatch{p: p, read: func(now time.Time) (Reading, claudeConfigOutcome) {
		return claudeConfigPush(now, readClaudeCredentials)
	}}
	t := time.NewTicker(claudeWatchPoll)
	defer t.Stop()
	for {
		select {
		case <-stop:
			return
		case <-t.C:
			w.tick(time.Now())
		}
	}
}

// claudeConfigWatch reads the config only when one of its files changed, or while an incomplete
// read is being retried. Tests drive tick directly, so no timing is involved.
type claudeConfigWatch struct {
	p       *Poller
	read    func(now time.Time) (Reading, claudeConfigOutcome)
	seen    claudeWatchStamp
	retries int
}

func (w *claudeConfigWatch) tick(now time.Time) {
	stamp := claudeWatchStampNow()
	if stamp != w.seen {
		w.seen, w.retries = stamp, claudeConfigRetries
	} else if w.retries == 0 {
		return
	}
	r, outcome := w.read(now)
	switch outcome {
	case claudeConfigVerified:
		w.retries = 0
		// Observe moves the widget only for a newer observation, so an unchanged cache
		// re-read after a redraw raises no change.
		w.p.Observe(ItemClaude, r)
	case claudeConfigRetry:
		w.retries--
	default:
		w.retries = 0
	}
}

func claudeWatchStampNow() claudeWatchStamp {
	return claudeWatchStamp{
		config:      claudeFileStampOf(claudeActiveConfigPath()),
		credentials: claudeFileStampOf(claudeCredentialsPath()),
	}
}

func claudeFileStampOf(path string) claudeFileStamp {
	info, err := os.Stat(path)
	if err != nil || !info.Mode().IsRegular() {
		return claudeFileStamp{}
	}
	return claudeFileStamp{mod: info.ModTime().UnixNano(), size: info.Size(), present: true}
}

// claudeConfigPush returns the cached usage only when it is bound to the signed-in account. Claude
// Code writes cachedUsageUtilization with the accountUuid that was current when it fetched, and
// only while that account is still current. This config's own oauthAccount must name the same
// account, exactly. The sign-in must not change during the read, and the cache must not predate
// the sign-in file, so a cache from before a switch or token refresh is never pushed.
// readCredentials is a seam that lets a test change the sign-in between the two reads.
func claudeConfigPush(now time.Time, readCredentials func() ([]byte, error)) (Reading, claudeConfigOutcome) {
	path := claudeActiveConfigPath()
	if path == "" {
		return Reading{}, claudeConfigIneligible
	}
	before, err := readCredentials()
	if err != nil {
		return Reading{}, claudeReadOutcome(err)
	}
	identity := claudeCredentialIdentity(string(before))
	if identity == "" {
		return Reading{}, claudeConfigIneligible
	}
	raw, err := readClaudeConfigBounded(path)
	if err != nil {
		return Reading{}, claudeReadOutcome(err)
	}
	var cfg claudeConfigCache
	if err := json.Unmarshal(raw, &cfg); err != nil {
		return Reading{}, claudeConfigRetry
	}
	after, err := readCredentials()
	if err != nil {
		return Reading{}, claudeReadOutcome(err)
	}
	if claudeCredentialIdentity(string(after)) != identity {
		return Reading{}, claudeConfigRetry
	}
	credsInfo, err := os.Stat(claudeCredentialsPath())
	if err != nil {
		return Reading{}, claudeReadOutcome(err)
	}

	cu := cfg.CachedUsageUtilization
	if cfg.OAuthAccount == nil || cfg.OAuthAccount.AccountUUID == "" ||
		cu == nil || cu.AccountUUID != cfg.OAuthAccount.AccountUUID || cu.FetchedAtMs <= 0 || len(cu.Utilization) == 0 {
		return Reading{}, claudeConfigIneligible
	}
	observedAt, ok := fromUnixMs(float64(cu.FetchedAtMs))
	if !ok || observedAt.After(now.Add(30*time.Second)) || now.Sub(observedAt) > claudeSnapshotFresh ||
		observedAt.Before(credsInfo.ModTime()) {
		return Reading{}, claudeConfigIneligible
	}

	plan := ""
	if sign := ClaudeSignIn(string(before)); sign.Plan != nil {
		plan = strings.TrimSpace(*sign.Plan)
	}
	if plan == "" {
		plan = normalizeClaudeOrgType(cfg.OAuthAccount.OrganizationType)
	}
	var planPtr *string
	if plan != "" {
		planPtr = &plan
	}
	r := ParseClaudeUsage(string(cu.Utilization), planPtr, now)
	if !r.OK() {
		return Reading{}, claudeConfigIneligible
	}
	// The reading keeps the cache's own time, so the widget reports the data's age, not the
	// time the file was seen.
	r.ObservedAt = observedAt

	// Grants come only from this sign-in's own verified history, with the time they were
	// verified. Without that history they are reported as unverified, never left nil.
	if history, ok := claudeResetHistory(identity, now); ok && history.ResetCredits != nil && len(history.ResetCredits.Grants) > 0 {
		verified := *history.ResetCredits
		// The grants were Available when verified. Their own ObservedAt shows how old they are.
		verified.Status = ResetCreditsAvailable
		return withClaudeReset(r, verified), claudeConfigVerified
	}
	return withoutClaudeResetCredits(r, "Banked resets have not been verified for this sign-in."), claudeConfigVerified
}

// readClaudeConfigBounded reads the active config through core.Open, so Claude Code can rename a
// new file over it while this reads. A file over the cap is refused rather than read in part.
func readClaudeConfigBounded(path string) ([]byte, error) {
	f, err := core.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > claudeConfigMaxBytes {
		return nil, errClaudeConfigUnusable
	}
	b, err := io.ReadAll(io.LimitReader(f, claudeConfigMaxBytes+1))
	if err != nil {
		return nil, err
	}
	if len(b) > claudeConfigMaxBytes {
		return nil, errClaudeConfigUnusable
	}
	return b, nil
}

// claudeReadOutcome says whether a failed read can settle on the next tick. A missing file or an
// unusable one will not change by itself. Any other failure may clear as Claude Code finishes
// writing.
func claudeReadOutcome(err error) claudeConfigOutcome {
	if errors.Is(err, os.ErrNotExist) || errors.Is(err, errClaudeConfigUnusable) {
		return claudeConfigIneligible
	}
	return claudeConfigRetry
}

// claudeActiveConfigPath is the global config Claude Code reads now: CLAUDE_CONFIG_DIR's
// .claude.json when that is set, else ~/.claude.json. Backups are never read.
func claudeActiveConfigPath() string {
	if dir := envDir("CLAUDE_CONFIG_DIR"); dir != "" {
		return filepath.Join(dir, ".claude.json")
	}
	home := strings.TrimSpace(proc.Home())
	if home == "" {
		return ""
	}
	return filepath.Join(home, ".claude.json")
}

// claudeCredentialsPath is the sign-in file beside the config folder. Where the sign-in is not in
// this file (the macOS Keychain), the config push stays off: nothing here can bind the cache to it.
func claudeCredentialsPath() string {
	return filepath.Join(ClaudeHome(), ".credentials.json")
}

func readClaudeCredentials() ([]byte, error) {
	return core.ReadFile(claudeCredentialsPath())
}
