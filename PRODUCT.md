# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

## Users

Bennett, at his own Windows desk, while coding with several agents. The job is to see each agent's remaining quota without leaving that desk.

## Product Purpose

Show how much quota each coding agent has used, and when it resets, from the Tidemark taskbar pill he already watches. Success is a glance that stays current, and a failed reader that does not take the others or the desktop down with it.

## Positioning

Usage is read from each agent's own local credentials and CLIs, then shown in the Tidemark pill. A neighboring quota widget that opens its own window is not this product.

## Operating Context

Windows desktop. Tidemark keeps the native Windows taskbar and paints its pill inside it. The user works in Cursor and the other agents at the same time. Quota readings arrive in process; no quota helper runs at runtime. Tidemark draws no clock because MyDockFinder's bar already shows one.

## Capabilities and Constraints

- Agents: Claude, Kiro, Codex, Open Design, Copilot, Devin, Antigravity, Grok Bot, Command Code, Qoder, and OpenCode. A missing or failed reader shows as failed with a reason. The others keep working.
- The only quota UI is the Tidemark taskbar pill. Do not launch a floating `tidemark-quota.exe` window.
- `tidemark-quota.exe` is a console binary for `--print`, `--quota-service` (tests), and the Claude and Antigravity hooks. Tidemark never spawns it at runtime.
- The pill is focus-free: no activation, no Escape, no click-outside dismissal.
- Credentials are read-only. They are not cached and not written to logs.
- Quota rows are flat: a meter and percent left beside the label, the reset on the right. The footer says "Just checked" while the newest reading is under 60 s old, then "Checked Nm ago". There is no global "1 failed" count.
- The hero card ends with a passive Quota-Ready Watch row: 'Watching for > 0% left' while the agent has no quota, 'Ready' once it has. It has no toggle.
- Clicking an agent mark in the resting pill selects that agent and opens its popover; clicking the same mark again closes it. `+N` opens the popover with every agent listed, folded ones included, and keeps the list unfolded until the popover closes; clicking `+N` again closes the popover. Clicking the rest of the pill toggles the popover.
- The resting housing stays centered and only as wide as its contents. It does not become a full-width menu bar.
- Platform is recorded as `adaptive` because the shell is a desktop app, not a website. It ships on Windows only. It does not currently adapt its design per OS, and it does not ship on iOS or Android.
- UI copy is English. Reset times use the local clock.

## Brand Commitments

The desktop shell is named Tidemark. This repository is the quota module that Tidemark's pill shows.

## Evidence on Hand

- `AGENTS.md` and `docs/specs/2026-10-13-agent-quota-widget-design.md` describe the readers and the widget contract.
- `docs/superpowers/specs/2026-10-28-centered-housing-notch-design.md` records the centered housing.
- `tidemark/README.md` is Tidemark's public description. It is not a claim about who uses the quota notch.
- No testimonials, pricing, or usage benchmarks are on hand. Do not invent them.

## Product Principles

- The pill is for a glance while coding, not a second application.
- One agent's failure stays that agent's failure.
- Credentials are read, never kept.
- Closing Tidemark gives the Windows desktop back.
- The housing stays out of the way of the windows already on screen.
