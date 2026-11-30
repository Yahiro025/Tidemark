package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path"
	"path/filepath"
	"strings"
	"syscall"
	"time"
	"unicode/utf8"
	"unsafe"

	"agent-quota/internal/core"
	"agent-quota/quota"
	"golang.org/x/sys/windows"
)

const (
	bloomActivityPipeName         = `\\.\pipe\bloom-agent-activity`
	claudeActivityManifestFile    = "claude-activity-manifest.json"
	claudeActivityMaxInputBytes   = 64 * 1024
	claudeActivityMaxPayloadBytes = 2048
	claudeActivityPipeDeadline    = 1 * time.Second
	claudeActivityBridgeFlagToken = "--claude-activity-bridge"
)

var (
	claudeActivityEvents = []string{"Notification", "UserPromptSubmit", "Stop"}
	kernel32DLL          = syscall.NewLazyDLL("kernel32.dll")
	procWaitNamedPipeW   = kernel32DLL.NewProc("WaitNamedPipeW")
)

type claudeActivityHookRecord struct {
	Command string `json:"command"`
	SHA256  string `json:"sha256"`
}

// claudeActivityManifest stores only Bloom's owned hook entries so uninstall
// never needs a full backup of Claude's settings.json.
type claudeActivityManifest struct {
	Version     int                                 `json:"version"`
	InstalledAt string                              `json:"installed_at"`
	Hooks       map[string]claudeActivityHookRecord `json:"hooks"`
}

type agentActivityWirePayload struct {
	V         int    `json:"v"`
	AgentID   string `json:"agent_id"`
	SessionID string `json:"session_id"`
	PromptID  string `json:"prompt_id,omitempty"`
	State     string `json:"state"`
	Phase     string `json:"phase"`
	Cwd       string `json:"cwd,omitempty"`
	ClientPID int    `json:"client_pid,omitempty"`
}

func claudeActivityManifestPath(supportDir string) string {
	return filepath.Join(supportDir, claudeActivityManifestFile)
}

func claudeActivityBridgeCommand(exe string, hasGitBash bool) string {
	quotedExe := `"` + filepath.ToSlash(exe) + `"`
	if hasGitBash {
		return quotedExe + " " + claudeActivityBridgeFlagToken
	}
	return "& " + quotedExe + " " + claudeActivityBridgeFlagToken
}

func sha256Hex(s string) string {
	sum := sha256.Sum256([]byte(s))
	return hex.EncodeToString(sum[:])
}

func isOwnedActivityCommand(command string, manifest *claudeActivityManifest, event string, expectedExe string) bool {
	if manifest != nil {
		if rec, ok := manifest.Hooks[event]; ok && rec.SHA256 != "" {
			if sha256Hex(command) == rec.SHA256 {
				return true
			}
		}
	}
	hasFlag, hasExe := false, false
	expectedExe, _ = filepath.Abs(expectedExe)
	for _, token := range commandTokens(command) {
		if token == claudeActivityBridgeFlagToken {
			hasFlag = true
		}
		base := strings.ToLower(path.Base(strings.ReplaceAll(token, `\`, "/")))
		if base == "agentquota.exe" || base == "agent-quota.exe" {
			hasExe = true
		}
		if expectedExe != "" {
			if candidate, err := filepath.Abs(token); err == nil && strings.EqualFold(filepath.Clean(candidate), filepath.Clean(expectedExe)) {
				hasExe = true
			}
		}
	}
	return hasFlag && hasExe
}

func readActivityManifest(manifestPath string) *claudeActivityManifest {
	b, err := readBoundedFile(manifestPath, claudeStatuslineMaxSettings)
	if err != nil {
		return nil
	}
	var m claudeActivityManifest
	if json.Unmarshal(b, &m) != nil || m.Hooks == nil {
		return nil
	}
	return &m
}

func installClaudeActivityHooks() error {
	exe, err := os.Executable()
	if err != nil {
		return errors.New("could not resolve agentquota executable")
	}
	return installClaudeActivityHooksAt(
		filepath.Join(quota.ClaudeHome(), "settings.json"),
		claudeActivityManifestPath(core.Support()),
		exe,
		claudeGitBashPath() != "",
	)
}

func uninstallClaudeActivityHooks() error {
	exe, _ := os.Executable()
	return uninstallClaudeActivityHooksAt(
		filepath.Join(quota.ClaudeHome(), "settings.json"),
		claudeActivityManifestPath(core.Support()),
		exe,
	)
}

func installClaudeActivityHooksAt(settingsPath, manifestPath, exe string, hasGitBash bool) error {
	absExe, err := filepath.Abs(exe)
	if err != nil {
		return errors.New("could not resolve agentquota executable")
	}
	root, err := readClaudeSettings(settingsPath, true)
	if err != nil {
		return err
	}
	existingManifest := readActivityManifest(manifestPath)

	hooksMap := map[string]json.RawMessage{}
	if rawHooks, ok := root["hooks"]; ok && len(rawHooks) > 0 && string(rawHooks) != "null" {
		if err := json.Unmarshal(rawHooks, &hooksMap); err != nil || hooksMap == nil {
			return errors.New("unexpected hooks setting in Claude settings.json")
		}
	}

	command := claudeActivityBridgeCommand(absExe, hasGitBash)
	commandHash := sha256Hex(command)
	manifest := claudeActivityManifest{
		Version:     1,
		InstalledAt: time.Now().UTC().Format(time.RFC3339),
		Hooks:       make(map[string]claudeActivityHookRecord, len(claudeActivityEvents)),
	}

	for _, event := range claudeActivityEvents {
		var entries []json.RawMessage
		if rawList, ok := hooksMap[event]; ok && len(rawList) > 0 && string(rawList) != "null" {
			if err := json.Unmarshal(rawList, &entries); err != nil {
				return errors.New("unexpected hooks entry list for " + event)
			}
		}

		// Strip any prior owned command so repeat installs stay idempotent.
		filtered := filterEventHookEntries(entries, existingManifest, event, absExe)

		ownedGroup := map[string]any{
			"hooks": []map[string]any{
				{
					"type":    "command",
					"command": command,
					"timeout": 5,
				},
			},
		}
		ownedRaw, err := json.Marshal(ownedGroup)
		if err != nil {
			return err
		}
		filtered = append(filtered, ownedRaw)
		encodedList, err := json.Marshal(filtered)
		if err != nil {
			return err
		}
		hooksMap[event] = encodedList
		manifest.Hooks[event] = claudeActivityHookRecord{
			Command: command,
			SHA256:  commandHash,
		}
	}

	encodedHooks, err := json.Marshal(hooksMap)
	if err != nil {
		return err
	}
	root["hooks"] = encodedHooks
	encodedSettings, err := json.MarshalIndent(root, "", "  ")
	if err != nil {
		return err
	}
	encodedManifest, err := json.MarshalIndent(manifest, "", "  ")
	if err != nil {
		return err
	}
	if err := writeAtomic(manifestPath, encodedManifest, 0o600); err != nil {
		return err
	}
	return writeAtomic(settingsPath, encodedSettings, 0o600)
}

func uninstallClaudeActivityHooksAt(settingsPath, manifestPath, exe string) error {
	manifest := readActivityManifest(manifestPath)
	root, err := readClaudeSettings(settingsPath, false)
	if err != nil {
		if errors.Is(err, os.ErrNotExist) {
			_ = os.Remove(manifestPath)
			return nil
		}
		return err
	}

	rawHooks, hasHooks := root["hooks"]
	if !hasHooks || len(rawHooks) == 0 || string(rawHooks) == "null" {
		_ = os.Remove(manifestPath)
		return nil
	}

	var hooksMap map[string]json.RawMessage
	if err := json.Unmarshal(rawHooks, &hooksMap); err != nil || hooksMap == nil {
		return errors.New("unexpected hooks setting in Claude settings.json")
	}

	changed := false
	for _, event := range claudeActivityEvents {
		rawList, ok := hooksMap[event]
		if !ok || len(rawList) == 0 || string(rawList) == "null" {
			continue
		}
		var entries []json.RawMessage
		if err := json.Unmarshal(rawList, &entries); err != nil {
			continue
		}
		filtered := filterEventHookEntries(entries, manifest, event, exe)
		if len(filtered) != len(entries) {
			changed = true
		} else if len(entries) > 0 {
			before, _ := json.Marshal(entries)
			after, _ := json.Marshal(filtered)
			if string(before) != string(after) {
				changed = true
			}
		}
		if len(filtered) == 0 {
			delete(hooksMap, event)
		} else {
			encodedList, err := json.Marshal(filtered)
			if err != nil {
				return err
			}
			hooksMap[event] = encodedList
		}
	}

	if changed {
		if len(hooksMap) == 0 {
			delete(root, "hooks")
		} else {
			encodedHooks, err := json.Marshal(hooksMap)
			if err != nil {
				return err
			}
			root["hooks"] = encodedHooks
		}
		encodedSettings, err := json.MarshalIndent(root, "", "  ")
		if err != nil {
			return err
		}
		if err := writeAtomic(settingsPath, encodedSettings, 0o600); err != nil {
			return err
		}
	}
	_ = os.Remove(manifestPath)
	return nil
}

func filterEventHookEntries(entries []json.RawMessage, manifest *claudeActivityManifest, event, exe string) []json.RawMessage {
	var out []json.RawMessage
	for _, rawEntry := range entries {
		var obj map[string]json.RawMessage
		if json.Unmarshal(rawEntry, &obj) != nil || obj == nil {
			out = append(out, rawEntry)
			continue
		}

		// Legacy flat hook shape: { "type": "command", "command": "..." }
		if rawCmd, ok := obj["command"]; ok {
			var cmd string
			if json.Unmarshal(rawCmd, &cmd) == nil && isOwnedActivityCommand(cmd, manifest, event, exe) {
				continue
			}
		}

		// Standard matcher-group shape: { "matcher": "...", "hooks": [ { "type": "command", "command": "..." } ] }
		if rawNested, ok := obj["hooks"]; ok {
			var nested []json.RawMessage
			if json.Unmarshal(rawNested, &nested) == nil {
				var keptNested []json.RawMessage
				for _, item := range nested {
					var h map[string]json.RawMessage
					if json.Unmarshal(item, &h) == nil && h != nil {
						if rawCmd, hasCmd := h["command"]; hasCmd {
							var cmd string
							if json.Unmarshal(rawCmd, &cmd) == nil && isOwnedActivityCommand(cmd, manifest, event, exe) {
								continue
							}
						}
					}
					keptNested = append(keptNested, item)
				}
				if len(keptNested) == 0 {
					continue
				}
				if len(keptNested) != len(nested) {
					if encodedNested, err := json.Marshal(keptNested); err == nil {
						obj["hooks"] = encodedNested
						if reencoded, err := json.Marshal(obj); err == nil {
							out = append(out, reencoded)
							continue
						}
					}
				}
			}
		}
		out = append(out, rawEntry)
	}
	return out
}

func parseClaudeActivityEvent(raw []byte) (agentActivityWirePayload, bool) {
	if len(raw) == 0 || len(raw) > claudeActivityMaxInputBytes {
		return agentActivityWirePayload{}, false
	}
	var in struct {
		HookEventName    string `json:"hook_event_name"`
		Event            string `json:"event"`
		NotificationType string `json:"notification_type"`
		SessionID        string `json:"session_id"`
		PromptID         string `json:"prompt_id"`
		TurnID           string `json:"turn_id"`
		Cwd              string `json:"cwd"`
	}
	if json.Unmarshal(raw, &in) != nil {
		return agentActivityWirePayload{}, false
	}

	ev := strings.TrimSpace(in.HookEventName)
	if ev == "" {
		ev = strings.TrimSpace(in.Event)
	}

	var state, phase string
	switch ev {
	case "UserPromptSubmit":
		state = "running"
		phase = "Prompt active"
	case "Notification":
		state = "waiting_input"
		switch strings.TrimSpace(in.NotificationType) {
		case "permission_prompt":
			phase = "Permission needed"
		case "idle_prompt":
			phase = "Waiting for input"
		default:
			phase = "Notification"
		}
	case "Stop":
		state = "completed"
		phase = "Turn finished"
	default:
		return agentActivityWirePayload{}, false
	}

	sessionID := strings.TrimSpace(in.SessionID)
	if sessionID == "" {
		sessionID = "claude-default"
	}
	promptID := strings.TrimSpace(in.PromptID)
	if promptID == "" {
		promptID = strings.TrimSpace(in.TurnID)
	}

	payload := agentActivityWirePayload{
		V:         1,
		AgentID:   "claude",
		SessionID: truncateUTF8(sessionID, 128),
		PromptID:  truncateUTF8(promptID, 128),
		State:     state,
		Phase:     phase,
		Cwd:       strings.TrimSpace(in.Cwd),
		ClientPID: os.Getppid(),
	}
	return payload, true
}

func encodeBoundedActivityPayload(payload agentActivityWirePayload) ([]byte, bool) {
	b, err := json.Marshal(payload)
	if err == nil && len(b) < claudeActivityMaxPayloadBytes {
		return b, true
	}
	if payload.Cwd != "" {
		overflow := len(b) - (claudeActivityMaxPayloadBytes - 64)
		if overflow > 0 && overflow < len(payload.Cwd) {
			payload.Cwd = truncateUTF8(payload.Cwd, len(payload.Cwd)-overflow)
		} else {
			payload.Cwd = ""
		}
		b, err = json.Marshal(payload)
		if err == nil && len(b) < claudeActivityMaxPayloadBytes {
			return b, true
		}
	}
	payload.Cwd = ""
	payload.PromptID = ""
	b, err = json.Marshal(payload)
	if err != nil || len(b) >= claudeActivityMaxPayloadBytes {
		return nil, false
	}
	return b, true
}

func truncateUTF8(s string, maxBytes int) string {
	if maxBytes <= 0 {
		return ""
	}
	if len(s) <= maxBytes {
		return s
	}
	n := maxBytes
	for n > 0 && !utf8.RuneStart(s[n]) {
		n--
	}
	return s[:n]
}

func sendClaudeActivityPipe(line []byte) error {
	pipeName, err := windows.UTF16PtrFromString(bloomActivityPipeName)
	if err != nil {
		return err
	}
	deadline := time.Now().Add(claudeActivityPipeDeadline)
	for {
		handle, err := windows.CreateFile(
			pipeName,
			windows.GENERIC_WRITE,
			0,
			nil,
			windows.OPEN_EXISTING,
			0,
			0,
		)
		if err == nil {
			defer windows.CloseHandle(handle)
			msg := append(append([]byte(nil), line...), '\n')
			var written uint32
			return windows.WriteFile(handle, msg, &written, nil)
		}
		if err != windows.ERROR_PIPE_BUSY {
			return err
		}
		rem := time.Until(deadline)
		if rem <= 0 {
			return errors.New("named pipe busy timeout")
		}
		waitMs := uint32(rem.Milliseconds())
		if waitMs == 0 {
			waitMs = 1
		}
		r1, _, _ := procWaitNamedPipeW.Call(uintptr(unsafe.Pointer(pipeName)), uintptr(waitMs))
		if r1 == 0 {
			return errors.New("wait named pipe failed")
		}
	}
}

func runClaudeActivityBridge(r io.Reader) int {
	raw, err := io.ReadAll(io.LimitReader(r, claudeActivityMaxInputBytes+1))
	if err != nil {
		return 0
	}
	payload, ok := parseClaudeActivityEvent(raw)
	if !ok {
		return 0
	}
	encoded, ok := encodeBoundedActivityPayload(payload)
	if !ok {
		return 0
	}
	_ = sendClaudeActivityPipe(encoded)
	return 0
}
