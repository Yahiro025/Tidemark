package quota

// read.rs: the readers, Quota.Kiro, Codex, Open Design and Claude, which touch kiro-cli,
// the disk and the network. Each blocks; OwlApp ran them off the UI thread, and so does the
// poller (schedule.go). The Windows locations are the C#'s; the Linux ones are where the
// same tools keep the same files there; on a Mac Codex's files are where Codex puts them,
// and Claude Code's sign-in is in the login Keychain.

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"time"

	"agent-quota/internal/core"
	"agent-quota/internal/proc"
)

func envDir(name string) string {
	if v := os.Getenv(name); strings.TrimSpace(v) != "" {
		return v
	}
	return ""
}

// MARK: Kiro CLI

// Kiro is kiro-cli's own report: `kiro-cli chat --no-interactive /usage`. One deadline of
// 25 s for the exit and both pipes: a grandchild that inherits stdout can hold it open
// after kiro-cli itself has gone. On a timeout the whole tree is killed.
func Kiro() Reading { r, _ := KiroRead(); return r }

// KiroRead is the reading and the raw credits behind it, made from the one report (it takes
// eight seconds to print, so the daily credits must not ask twice).
func KiroRead() (Reading, *KiroUsage) {
	exe := proc.Find("kiro-cli")
	if exe == "" {
		return Fail("kiro-cli isn’t installed or isn’t on PATH."), nil
	}
	return kiroBoth(exe, []string{"chat", "--no-interactive", "/usage"}, 25*time.Second)
}

func KiroWith(exe string, args []string, limit time.Duration) Reading {
	r, _ := kiroBoth(exe, args, limit)
	return r
}

// kiroBoth gives the credits only when the reading itself is good, so a failure text that
// happens to hold a credit line is never recorded.
func kiroBoth(exe string, args []string, limit time.Duration) (Reading, *KiroUsage) {
	text, failed := kiroOutput(exe, args, limit)
	if failed != nil {
		return *failed, nil
	}
	r := ParseKiro(text)
	if !r.OK() {
		return r, nil
	}
	if u, ok := ParseKiroUsage(text); ok {
		return r, &u
	}
	return r, nil
}

func kiroOutput(exe string, args []string, limit time.Duration) (string, *Reading) {
	g, err := proc.Spawn(proc.Hidden(exe, args...))
	if err != nil {
		r := Fail(fmt.Sprintf("kiro-cli failed: %v", err))
		return "", &r
	}
	defer g.Close()
	start := time.Now()
	stdin, stdout, stderr := g.TakePipes()
	if stdin != nil {
		stdin.Close()
	}
	type piece struct {
		i int
		s string
	}
	ch := make(chan piece, 2)
	for i, p := range [2]*os.File{stdout, stderr} {
		go func() {
			var b []byte
			if p != nil {
				b, _ = io.ReadAll(p)
				p.Close()
			}
			ch <- piece{i, core.Lossy(b)}
		}()
	}
	timedOut := func() (string, *Reading) {
		g.Kill()
		r := Fail("kiro-cli didn’t answer in time.")
		return "", &r
	}
	if _, ok := g.WaitTimeout(limit); !ok {
		return timedOut()
	}
	var out [2]string
	for range 2 {
		select {
		case x := <-ch:
			out[x.i] = x.s
		case <-time.After(max(limit-time.Since(start), 0)):
			return timedOut()
		}
	}
	return out[0] + "\n" + out[1], nil
}

// MARK: Codex

// CodexHome is CODEX_HOME, else ~/.codex (the same on Windows, Linux and macOS).
func CodexHome() string {
	if d := envDir("CODEX_HOME"); d != "" {
		return d
	}
	return filepath.Join(proc.Home(), ".codex")
}

// CodexUsageURL is the account usage endpoint the Codex CLI itself renders.
const CodexUsageURL = "https://chatgpt.com/backend-api/wham/usage"

// Codex prefers the live account usage the CLI shows and falls back to the rollout
// snapshot for offline or signed-out machines.
func Codex(now time.Time) Reading { return CodexAt(CodexHome(), CodexUsageURL, now) }

// CodexAt reads Codex's own sign-in (read-only, never refreshed or logged) and asks the
// same usage endpoint the CLI does. The log fallback stays because the endpoint needs a
// signed-in ChatGPT account and a working connection.
func CodexAt(home, url string, now time.Time) Reading {
	if r, ok := codexLive(home, url, now); ok {
		return r
	}
	return CodexIn(home, now)
}

func codexLive(home, url string, now time.Time) (Reading, bool) {
	b, err := core.ReadFile(filepath.Join(home, "auth.json"))
	if err != nil {
		return Reading{}, false
	}
	root, ok := parse(core.Lossy(b))
	if !ok {
		return Reading{}, false
	}
	tokens, ok := objOf(root, "tokens")
	if !ok {
		return Reading{}, false
	}
	token := strOf(tokens, "access_token")
	if token == nil || *token == "" {
		return Reading{}, false
	}
	account := ""
	if id := strOf(tokens, "account_id"); id != nil {
		account = *id
	}
	headers := [][2]string{
		{"Authorization", "Bearer " + *token},
		{"chatgpt-account-id", account},
		{"Accept", "application/json"},
		{"User-Agent", "agent-quota"},
	}
	status, _, body, ok := httpGet(url, headers)
	if !ok || status != 200 {
		return Reading{}, false
	}
	r, parsed := ParseCodexUsage(body, now)
	if !parsed {
		return Reading{}, false
	}
	r.ResetCredits = &ResetCredits{Status: ResetCreditsUnavailable}
	if n, ok := codexResetCredits(strings.TrimSuffix(url, "/usage")+"/rate-limit-reset-credits", headers); ok {
		r.ResetCredits = &ResetCredits{Status: ResetCreditsAvailable}
		if n > 0 {
			r.ResetCredits.Grants = []ResetCreditGrant{{Kind: ResetCreditUnknown, Count: n}}
		}
		r.Details = append(r.Details, Detail{Label: "Banked resets", Value: fmt.Sprintf("%d available", n)})
	}
	return r, true
}

func codexResetCredits(url string, headers [][2]string) (int, bool) {
	status, _, body, ok := httpGet(url, headers)
	if !ok || status != 200 {
		return 0, false
	}
	return ParseCodexResetCredits(body)
}

// lastEvent is Quota.LastEvent: when a Codex session log last had an event, the
// "timestamp" that starts its last line, read from the file's last 8 KB. False when it
// can't be read.
func lastEvent(path string) (time.Time, bool) {
	f, err := core.Open(path)
	if err != nil {
		return time.Time{}, false
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		return time.Time{}, false
	}
	n := min(st.Size(), 8192)
	buf := make([]byte, n)
	if _, err := f.ReadAt(buf, st.Size()-n); err != nil && err != io.EOF {
		return time.Time{}, false
	}
	tail := core.Lossy(buf)
	const key = `{"timestamp":"`
	i := strings.LastIndex(tail, key)
	if i < 0 {
		return time.Time{}, false
	}
	rest := tail[i+len(key):]
	end := strings.IndexByte(rest, '"')
	if end < 0 {
		return time.Time{}, false
	}
	t, err := time.Parse(time.RFC3339, rest[:end])
	return t.UTC(), err == nil
}

type rollout struct {
	at   time.Time
	path string
}

func rollouts(dir string, out *[]rollout) error {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return err
	}
	for _, e := range entries {
		p := filepath.Join(dir, e.Name())
		if e.IsDir() {
			if err := rollouts(p, out); err != nil {
				return err
			}
		} else if name := e.Name(); strings.HasPrefix(name, "rollout-") && strings.HasSuffix(name, ".jsonl") {
			info, err := e.Info()
			if err != nil {
				return err
			}
			*out = append(*out, rollout{info.ModTime().UTC(), p})
		}
	}
	return nil
}

func CodexIn(home string, now time.Time) Reading {
	sessions := filepath.Join(home, "sessions")
	if st, err := os.Stat(sessions); err != nil || !st.IsDir() {
		return Fail("No Codex sessions on this PC yet.")
	}
	var files []rollout
	if err := rollouts(sessions, &files); err != nil {
		return Fail(fmt.Sprintf("Couldn’t read Codex’s logs: %v", err))
	}
	// Ranked by the time of each file's last event, not its modified time: Codex keeps a
	// session's file open and Windows leaves the modified time at about when it was made,
	// so a long session's new limits were skipped. Opens every rollout file for its last
	// few KB; fine for thousands of sessions.
	for i := range files {
		if t, ok := lastEvent(files[i].path); ok {
			files[i].at = t
		}
	}
	// OrderByDescending is stable: equal times keep the walk's order.
	sort.SliceStable(files, func(a, b int) bool { return files[a].at.After(files[b].at) })
	for _, f := range files[:min(len(files), 8)] {
		// Read from the end: a rollout can be hundreds of MB and only its last accepted
		// line counts, so holding it whole cost over a gigabyte per poll.
		q, ok, err := rolloutLimits(f.path, now)
		if err != nil {
			return Fail(fmt.Sprintf("Couldn’t read Codex’s logs: %v", err))
		}
		if ok {
			return q
		}
	}
	return Fail("Codex hasn’t recorded any limits yet — use it once.")
}

// MARK: HTTP

// httpGet is a GET with the given headers: its status, response headers and body,
// or false when the host couldn't be reached (a connection error or the 15 s timeout,
// as HttpClient has). Statuses are the caller's to read.
func httpGet(url string, headers [][2]string) (int, http.Header, string, bool) {
	req, err := http.NewRequest("GET", url, nil)
	if err != nil {
		return 0, nil, "", false
	}
	for _, h := range headers {
		req.Header.Set(h[0], h[1])
	}
	res, err := (&http.Client{Timeout: 15 * time.Second}).Do(req)
	if err != nil {
		return 0, nil, "", false
	}
	defer res.Body.Close()
	body, err := io.ReadAll(io.LimitReader(res.Body, 16<<20))
	if err != nil {
		return 0, nil, "", false
	}
	return res.StatusCode, res.Header, core.Lossy(body), true
}

// MARK: Claude Code

// ClaudeHome is CLAUDE_CONFIG_DIR, else ~/.claude (the same on Windows, Linux and macOS).
func ClaudeHome() string {
	if d := envDir("CLAUDE_CONFIG_DIR"); d != "" {
		return d
	}
	return filepath.Join(proc.Home(), ".claude")
}

const ClaudeURL = "https://api.anthropic.com/api/oauth/usage"

const claudeSignIn = "Sign in to Claude Code with a Claude plan (Pro or Max) first."

// ClaudeKeychainMissing is what the quota says on a Mac when neither the Keychain nor the
// file gives a sign-in.
const ClaudeKeychainMissing = "Claude Code credentials are unavailable. Sign in and allow Hover to read the Claude Code Keychain entry."

// ClaudeKeychainService is the Keychain item Claude Code keeps its sign-in in on a Mac: a
// generic password of this service, whose value is the text .credentials.json holds
// elsewhere.
const ClaudeKeychainService = "Claude Code-credentials"

// Claude: on a Mac Claude Code keeps its sign-in in the Keychain, and the file is the
// fallback; elsewhere it is the file.
// Claude prefers live account usage. Status-line and cached readings remain
// available when the authenticated request fails.
func Claude(now time.Time) Reading {
	r, identity := claudeOAuth(now)
	if identity != "" {
		current, _ := claudeCredentials()
		if currentIdentity := claudeCredentialIdentity(current); currentIdentity != identity {
			r = Fail("Claude Code’s sign-in changed during the quota check.")
			identity = currentIdentity
		}
	}
	history, hasHistory := claudeResetHistory(identity, now)
	if r.OK() {
		r.ObservedAt = now.UTC()
	}
	if identity != "" && r.ResetCredits != nil &&
		(r.ResetCredits.Status == ResetCreditsAvailable || r.ResetCredits.Status == ResetCreditsUnsupported) {
		r.ResetCredits.ObservedAt = now.UTC()
		if !recordClaudeResetHistory(identity, r, now) {
			core.Logf("claude: could not save verified reset history")
		}
	}
	if r.OK() {
		if r.ResetCredits != nil && r.ResetCredits.Status == ResetCreditsUnavailable && hasHistory && history.ResetCredits != nil {
			history.ResetCredits.Reason = r.ResetCredits.Reason
			r.ResetCredits = history.ResetCredits
		}
		recordClaudeReadingSnapshot(r, now)
		return r
	}
	if hasHistory && history.OK() && history.ResetCredits != nil {
		history.ResetCredits.Reason = r.Detail
		return history
	}
	if fresh, ok := claudeSnapshotReading(now); ok {
		return withoutClaudeResetCredits(fresh, r.Detail)
	}
	if cached, ok := claudeCachedReading(now); ok {
		return withoutClaudeResetCredits(cached, r.Detail)
	}
	if strings.Contains(r.Detail, "sign-in has expired") {
		r.Detail = "Claude Code’s sign-in has expired — Claude quota updates next time Claude Code runs."
	}
	return withoutClaudeResetCredits(r, r.Detail)
}

const claudeLiveUsageURL = ClaudeURL + "?cedar_ember=1"
const claudeResetUserAgent = "claude-cli/2.1.280 (external, cli)"

func withoutClaudeResetCredits(r Reading, reason string) Reading {
	r.ResetCredits = &ResetCredits{Status: ResetCreditsUnavailable, Reason: reason}
	return r
}

func withClaudeReset(r Reading, credits ResetCredits) Reading {
	r.ResetCredits = &credits
	if credits.Status == ResetCreditsAvailable {
		count := 0
		for _, grant := range credits.Grants {
			count += grant.Count
		}
		r.Details = append(r.Details, Detail{Label: "Banked resets", Value: fmt.Sprintf("%d available", count)})
	}
	return r
}

func claudeOAuth(now time.Time) (Reading, string) {
	credentials, reason := claudeCredentials()
	if reason != "" {
		return Fail(reason), ""
	}
	identity := claudeCredentialIdentity(credentials)
	return claudeWithRequest(credentials, claudeLiveUsageURL, ClaudeURL, now, claudeResetUserAgent, true), identity
}

func claudeCredentials() (string, string) {
	file := filepath.Join(ClaudeHome(), ".credentials.json")
	text, err := claudeKeychain()
	if err != nil {
		core.Logf("claude: the Keychain wouldn't give Claude Code's sign-in - %v", err)
	}
	if text != nil {
		return *text, ""
	}
	if st, err := os.Stat(file); err != nil || !st.Mode().IsRegular() {
		if runtime.GOOS == "darwin" {
			return "", ClaudeKeychainMissing
		}
		return "", claudeSignIn
	}
	b, err := core.ReadFile(file)
	if err != nil {
		return "", fmt.Sprintf("Couldn’t read Claude Code’s sign-in: %v", err)
	}
	return core.TextOf(b), ""
}

func claudeCredentialIdentity(credentials string) string {
	sign := ClaudeSignIn(credentials)
	scope := claudeScope()
	if sign.Token == nil || scope == "" {
		return ""
	}
	h := sha256.New()
	_, _ = io.WriteString(h, scope)
	_, _ = h.Write([]byte{0})
	_, _ = io.WriteString(h, *sign.Token)
	return hex.EncodeToString(h.Sum(nil))
}

// ClaudeAt is Claude Code's plan limits, as its /usage shows them, asked of
// api.anthropic.com with its own sign-in, read-only: the sign-in is never refreshed, which
// would rotate Claude Code's tokens underneath it.
func ClaudeAt(file, url string, now time.Time) Reading {
	return claudeAt(file, url, now)
}

func claudeAt(file, url string, now time.Time) Reading {
	return claudeAtRequest(file, url, url, now, "Hover", false)
}

func claudeAtRequest(file, requestURL, backoffURL string, now time.Time, userAgent string, includeReset bool) Reading {
	if st, err := os.Stat(file); err != nil || !st.Mode().IsRegular() {
		return Fail(claudeSignIn)
	}
	b, err := core.ReadFile(file)
	if err != nil {
		return Fail(fmt.Sprintf("Couldn’t read Claude Code’s sign-in: %v", err))
	}
	return claudeWithRequest(core.TextOf(b), requestURL, backoffURL, now, userAgent, includeReset)
}

// ClaudeWith is ClaudeAt, with the sign-in's JSON already in hand (from the file or the
// Keychain).
func ClaudeWith(credentials, url string, now time.Time) Reading {
	return claudeWith(credentials, url, now)
}

func claudeWith(credentials, url string, now time.Time) Reading {
	return claudeWithRequest(credentials, url, url, now, "Hover", false)
}

func claudeWithRequest(credentials, requestURL, backoffURL string, now time.Time, userAgent string, includeReset bool) Reading {
	sign := ClaudeSignIn(credentials)
	if sign.Token == nil {
		return Fail(claudeSignIn)
	}
	if sign.Expires != nil && !sign.Expires.After(now.Add(60*time.Second)) {
		return Fail("Claude Code’s sign-in has expired — run claude to renew it.")
	}
	if r, blocked := checkBackoff(backoffURL, now); blocked {
		return r
	}
	status, header, body, ok := httpGet(requestURL, [][2]string{{"Authorization", "Bearer " + *sign.Token}, {"anthropic-beta", "oauth-2025-04-20"},
		{"Accept", "application/json"}, {"User-Agent", userAgent}})
	switch {
	case !ok:
		return Fail("Couldn’t reach api.anthropic.com.")
	case status == 401:
		return Fail("Anthropic refused Claude Code’s sign-in — run claude to renew it.")
	case status == 403:
		return Fail("This sign-in can’t read plan usage — run claude and sign in again.")
	case status == 429:
		return recordBackoff(backoffURL, "Anthropic", header.Get("Retry-After"), now)
	case status < 200 || status >= 300:
		return Fail(fmt.Sprintf("api.anthropic.com answered %d.", status))
	}
	clearBackoff(backoffURL)
	if includeReset {
		r, credits := parseClaudeUsageAndReset(body, sign.Plan, now)
		if credits.Status == ResetCreditsAvailable || credits.Status == ResetCreditsUnsupported {
			credits.ObservedAt = now.UTC()
		}
		return withClaudeReset(r, credits)
	}
	return ParseClaudeUsage(body, sign.Plan, now)
}

// Present is whether the agent's files/tools are on this PC (cheap, no network).
func Present(id string) bool {
	switch id {
	case ItemClaude:
		return presentFile(ClaudeHome())
	case ItemCodex:
		return presentDir(CodexHome() + "/sessions")
	case ItemOpenDesign:
		return OpenDesignVela() != ""
	case ItemKiro:
		return proc.Find("kiro-cli") != ""
	case ItemCopilot:
		return proc.Find("gh") != ""
	case ItemDevin:
		return DevinPresent()
	case ItemAntigravity:
		return AntigravityPresent()
	case ItemGrokBot:
		return GrokBotPresent()
	case ItemCommandCode:
		return CommandCodePresent()
	case ItemQoder:
		return QoderPresent()
	case ItemOpenCode:
		return proc.Find("opencode") != ""
	}
	return false
}

func presentFile(p string) bool {
	st, err := os.Stat(p)
	return err == nil && (st.Mode().IsRegular() || st.IsDir())
}

func presentDir(p string) bool {
	st, err := os.Stat(p)
	return err == nil && st.IsDir()
}

// ByID is one quota by its notch id.
func ByID(id string) Reading {
	now := time.Now().UTC()
	switch id {
	case ItemKiro:
		return Kiro()
	case ItemCodex:
		return Codex(now)
	case ItemClaude:
		return Claude(now)
	case ItemCopilot:
		return Copilot()
	case ItemDevin:
		return Devin()
	case ItemAntigravity:
		return Antigravity()
	case ItemGrokBot:
		return GrokBot()
	case ItemCommandCode:
		return CommandCode(now)
	case ItemQoder:
		return Qoder(now)
	case ItemOpenCode:
		return OpenCode(now)
	case ItemOpenDesign:
		return OpenDesign(now)
	}
	return Fail("Unknown quota agent.")
}
