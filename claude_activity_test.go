package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestClaudeActivityInstallAndUninstallPreservesThirdPartyHooks(t *testing.T) {
	dir := t.TempDir()
	configDir := filepath.Join(dir, "claude")
	supportDir := filepath.Join(dir, "support")
	if err := os.MkdirAll(configDir, 0o700); err != nil {
		t.Fatal(err)
	}
	settingsPath := filepath.Join(configDir, "settings.json")
	manifestPath := claudeActivityManifestPath(supportDir)
	exe := `C:\Program Files\Bloom\agentquota.exe`

	initial := `{
  "theme": "dark",
  "hooks": {
    "Notification": [
      {
        "matcher": "idle_prompt",
        "hooks": [
          { "type": "command", "command": "echo other-notify" }
        ]
      }
    ],
    "Stop": [
      {
        "matcher": "",
        "hooks": [
          { "type": "command", "command": "echo other-stop" },
          { "type": "command", "command": "\"C:/Old/agentquota.exe\" --claude-activity-bridge" }
        ]
      }
    ],
    "PreToolUse": [
      { "type": "command", "command": "echo keep-me" }
    ]
  }
}`
	if err := os.WriteFile(settingsPath, []byte(initial), 0o600); err != nil {
		t.Fatal(err)
	}

	if err := installClaudeActivityHooksAt(settingsPath, manifestPath, exe, true); err != nil {
		t.Fatalf("install failed: %v", err)
	}
	// Repeat install must stay idempotent.
	if err := installClaudeActivityHooksAt(settingsPath, manifestPath, exe, true); err != nil {
		t.Fatalf("repeat install failed: %v", err)
	}

	afterInstallBytes, err := os.ReadFile(settingsPath)
	if err != nil {
		t.Fatal(err)
	}
	afterInstall := string(afterInstallBytes)
	if !strings.Contains(afterInstall, "echo other-notify") || !strings.Contains(afterInstall, "echo other-stop") || !strings.Contains(afterInstall, "echo keep-me") {
		t.Fatalf("existing user hooks were altered: %s", afterInstall)
	}
	if strings.Count(afterInstall, "--claude-activity-bridge") != 3 {
		t.Fatalf("expected exactly 3 owned hook commands after idempotent install, got: %s", afterInstall)
	}

	var root map[string]json.RawMessage
	if err := json.Unmarshal(afterInstallBytes, &root); err != nil {
		t.Fatal(err)
	}
	if string(root["theme"]) != `"dark"` {
		t.Fatalf("unrelated setting lost: %s", string(root["theme"]))
	}

	manifest := readActivityManifest(manifestPath)
	if manifest == nil || len(manifest.Hooks) != 3 {
		t.Fatalf("expected 3 hook entries in manifest, got %+v", manifest)
	}

	if err := uninstallClaudeActivityHooksAt(settingsPath, manifestPath, exe); err != nil {
		t.Fatalf("uninstall failed: %v", err)
	}

	afterUninstallBytes, err := os.ReadFile(settingsPath)
	if err != nil {
		t.Fatal(err)
	}
	afterUninstall := string(afterUninstallBytes)
	if strings.Contains(afterUninstall, "--claude-activity-bridge") {
		t.Fatalf("owned hook command still present after uninstall: %s", afterUninstall)
	}
	if !strings.Contains(afterUninstall, "echo other-notify") || !strings.Contains(afterUninstall, "echo other-stop") || !strings.Contains(afterUninstall, "echo keep-me") {
		t.Fatalf("third-party hooks lost on uninstall: %s", afterUninstall)
	}
	if _, err := os.Stat(manifestPath); !os.IsNotExist(err) {
		t.Fatalf("expected manifest to be deleted on uninstall")
	}
}

func TestParseClaudeActivityEventMappingAndBounds(t *testing.T) {
	cases := []struct {
		name      string
		raw       string
		wantOK    bool
		wantState string
		wantPhase string
	}{
		{
			name:      "user prompt submit",
			raw:       `{"hook_event_name":"UserPromptSubmit","session_id":"s1","prompt_id":"p1","cwd":"C:\\repo"}`,
			wantOK:    true,
			wantState: "running",
			wantPhase: "Prompt active",
		},
		{
			name:      "permission prompt",
			raw:       `{"hook_event_name":"Notification","notification_type":"permission_prompt","session_id":"s1","cwd":"C:\\repo"}`,
			wantOK:    true,
			wantState: "waiting_input",
			wantPhase: "Permission needed",
		},
		{
			name:      "idle prompt",
			raw:       `{"hook_event_name":"Notification","notification_type":"idle_prompt","session_id":"s1"}`,
			wantOK:    true,
			wantState: "waiting_input",
			wantPhase: "Waiting for input",
		},
		{
			name:      "stop ignores stop_reason",
			raw:       `{"hook_event_name":"Stop","session_id":"s1","stop_reason":"sensitive_reason_must_be_ignored"}`,
			wantOK:    true,
			wantState: "completed",
			wantPhase: "Turn finished",
		},
		{
			name:   "unknown event ignored",
			raw:    `{"hook_event_name":"PreToolUse","session_id":"s1"}`,
			wantOK: false,
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			p, ok := parseClaudeActivityEvent([]byte(tc.raw))
			if ok != tc.wantOK {
				t.Fatalf("ok = %v, want %v", ok, tc.wantOK)
			}
			if !ok {
				return
			}
			if p.State != tc.wantState || p.Phase != tc.wantPhase || p.AgentID != "claude" || p.V != 1 {
				t.Fatalf("unexpected payload: %+v", p)
			}
			b, ok := encodeBoundedActivityPayload(p)
			if !ok || len(b) >= claudeActivityMaxPayloadBytes {
				t.Fatalf("bounded encoding failed: ok=%v len=%d", ok, len(b))
			}
			if strings.Contains(string(b), "sensitive_reason_must_be_ignored") {
				t.Fatalf("stop_reason leaked into wire payload: %s", string(b))
			}
		})
	}

	hugeCwd := strings.Repeat("a", 5000)
	p, ok := parseClaudeActivityEvent([]byte(`{"hook_event_name":"UserPromptSubmit","session_id":"s1","cwd":"` + hugeCwd + `"}`))
	if !ok {
		t.Fatal("expected valid parse for huge cwd")
	}
	b, ok := encodeBoundedActivityPayload(p)
	if !ok || len(b) >= claudeActivityMaxPayloadBytes {
		t.Fatalf("expected truncated payload under 2048 bytes, got ok=%v len=%d", ok, len(b))
	}
}
