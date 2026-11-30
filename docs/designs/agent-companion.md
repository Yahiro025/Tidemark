# Agent Companion: Product Review and Design

Date: 2026-11-16
Status: Product direction approved; connector feasibility and detailed interaction design remain open.

## Goal

Keep the existing Bloom quota display unchanged and extend the notch into a personal agent companion that can also serve other developers. The companion adds historical token usage and actionable notifications for existing sessions without becoming another full desktop utility suite.

Primary agents are Claude Code, Codex, Antigravity, and OpenDesign Go. The user runs them through T3 Code and OMP in Tern. An agent, its model provider, and its host are different concepts and must not be conflated.

## Existing feature assessment

The recommendations below are product judgments, not evidence that the user does or does not use a feature. No deletion is approved.

| Feature | Assessment | Reason |
| --- | --- | --- |
| Current quota display, resets, and per-agent failures | Keep unchanged | These provide the existing glanceable quota workflow. |
| Quota-ready watch | Retain as a candidate | A verified recovery notification serves a different purpose from a reset countdown. |
| Agent activity and return | Build on existing work | Session state and returning to work support the companion direction. Existing activity UI is Claude-focused. |
| Music and timer | Validate actual use | They may be useful independently but do not provide agent usage or session replies. MyDockFinder may overlap with some desktop controls. |
| Shelf, grouping, undo, and file actions | Validate actual use | Shelf workflows do not advance the core agent jobs; undo is valuable if the shelf remains in use. |
| OCR and clean-copy | Defer new investment | These are general desktop tools, not core agent workflows. OCR has a documented packaging and language-pack requirement. |
| Meetings, camera preview, and teleprompter | Defer new investment | These need a specific personal use case to justify their maintenance and interface space. |
| Presentation privacy | Validate for the user's sharing workflow | Redacting agent and workspace information can matter during screen sharing; capture exclusion must not be presented as a security guarantee. |
| Separate native quota window | Do not use as the product UI | The project's current product contract uses the Bloom notch only. |

The optional additions are described as default-off in `bloom/SETTINGS.md` and the additions plan; their native runtime proof is not established by this review. Historical docs and settings may describe removed or superseded capabilities. Confirm current behavior before proposing deletion.

## Token usage

- Preserve the existing quota presentation, including agent rows, resets, interactions, and failure handling.
- Add a distinct token view with per-agent totals, per-host totals for T3 Code and Tern/OMP, and a combined total across both hosts.
- Support today, the last seven days, the last 30 days, previous days, and all available history. Define calendar and time-zone boundaries during detailed design.
- Show input, output, and cache categories separately where the source reports them. Do not invent missing categories or convert quota percentages into token counts.
- Identify which agents, hosts, accounts, and date ranges contribute to every aggregate. Missing, stale, partial, or unavailable sources must not appear as zero or as complete coverage.
- Deduplicate the same underlying usage only when sources provide enough identity to establish equivalence. If overlap cannot be resolved, show source subtotals and label the combined figure as potentially overlapping rather than claiming an exact total.
- Treat all-time as all retained, discoverable history, not guaranteed lifetime usage. Read token metadata without collecting or displaying conversation content by default.

## Agent inbox

- Surface session events for input requests, completed turns or tasks, permission requests, and failures. Identify the originating host, agent, and session, plus project context when reliably available.
- A user-initiated reply should reach the same existing session. Do not silently create a new session or route a message to a different one.
- Permission requests require a verified host-supported approval mechanism. Do not treat arbitrary text, a notification hook, or a generic terminal keystroke as approval authority.
- Preserve the focus-free resting notch. Text entry may receive focus only after an intentional user action.
- If a connector cannot reliably identify or reply to a session, show the limitation and offer to open the original session when a verified link is available. Never claim that an unverified action succeeded.
- Keep notification volume bounded and preserve the current quota surface. Detailed grouping, dismissal, retention, and privacy controls need design and user approval.

## Chosen approach

Prefer host-native connectors for T3 Code and Tern/OMP. Reuse supported host interfaces and existing usage data where practical. Keep quota polling independent from token history and notification failures.

T3 Code's public documentation describes a Usage view with historical token and model breakdowns, plus an authenticated client/server architecture. The independent OMP Stats Tern plugin reads OMP's existing local statistics database and supports several date ranges. Neither establishes compatibility with the user's installed versions, complete OpenDesign Go attribution, or a stable third-party inline-reply integration.

Alternatives considered:

- Independent agent connectors: more control, but duplicate host logic and risk double-counting or interfering with sessions.
- Host extensions: preserve host ownership, but require changes or integration in multiple projects and depend on each host's extension capabilities.

## Open questions and verification

1. Inspect the installed T3 Code, Tern, OMP, and agent versions and their supported local interfaces without exposing credentials or conversation content.
2. Establish which host records each agent's input, output, cached tokens, timestamps, account, and session identity; identify retention and platform limits.
3. Establish whether T3 and OMP records overlap for any real session, and whether they provide stable identities for deduplication.
4. Verify event subscription, exact-session reply, and permission-response capabilities separately for each host. A running pane is not sufficient evidence that arbitrary input is safe to send.
5. Determine whether the user wants to keep each unrelated optional feature before recommending its removal. Preserve user data and settings unless removal is explicitly approved.
6. Design and validate the token view and inbox against the existing Bloom design system, Windows focus behavior, privacy expectations, and accessibility needs.

## Success criteria

- The existing quota display behaves as before.
- The token view distinguishes each supported agent and host, supports the requested periods, and never disguises missing coverage or unresolved overlap.
- Notifications identify the originating session. A reply is delivered only to the session the user selected, with truthful delivery status.
- Permission actions follow verified host semantics and require deliberate user action.
- Failed, unsupported, stale, and partial connectors remain visible without disrupting quotas or other sessions.
- No credentials or conversation bodies are logged or persisted by default.

## Sources

- [T3 Code usage and limits](https://github.com/pingdotgg/t3code/blob/main/docs/user/usage.md)
- [T3 Code architecture](https://github.com/pingdotgg/t3code/blob/main/docs/internals/overview.md)
- [Tern sessions and blocks](https://docs.stencil.so/tern/scripts/sessions.html)
- [Tern window plugin API](https://docs.stencil.so/tern/reference/api-window.html)
- [OMP Stats for Tern](https://github.com/BaLaurent/tern-omp-stats)
- [Claude Code usage and costs](https://code.claude.com/docs/en/costs)
- Local baseline: `PRODUCT.md`, `bloom/SETTINGS.md`, `quota/service_protocol.go`, and `docs/research/2026-11-14-notch-ux/REPORT.md`.

## Next action

Identify one existing T3 Code session and one Tern/OMP session to use as explicit examples for connector feasibility checks. Do not send messages or access conversation content without a separate deliberate action.
