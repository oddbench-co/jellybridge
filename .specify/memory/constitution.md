# JellyBridge Constitution

## Core Principles

### I. The Window Never Waits

- Blocking work (file I/O, network, image decoding, mpv commands that can stall) MUST NOT run on
  the UI thread, and MUST NOT run while a lock the UI thread takes is held.
- A user's action MUST show its effect in the next drawn frame; saving and reporting happen behind it.
- A change that can affect launch, drawing, or play-to-first-frame time MUST be measured before and
  after with the project's own tooling (`docs/PERFORMANCE.md`). A regression is not accepted.

Rationale: performance is the product's first priority and the reason it exists beside the web app.

### II. Bounded Resources

- Every cache, queue and stored collection MUST have a bound, or a written reason why its natural
  size is small.
- An idle window MUST NOT cost CPU: repaints are requested only when something changed.
- New per-frame or per-position-event work MUST NOT allocate or clone without need.
- A new dependency MUST be justified against writing the few lines it would replace.

Rationale: peak memory, CPU and network use are acceptance criteria, not an afterthought.

### III. The Viewer's Choice Is Respected

- What a screen shows as selected MUST be what happens when the viewer acts on it.
- An explicit choice by the viewer MUST win over every default, and MUST never be overwritten by an
  automatic decision.
- Layout and wording follow jellyfin-web; a deliberate difference MUST be written down in the
  feature's spec.
- A failure MUST be reported in plain words where the viewer can act on it, and MUST be logged
  otherwise. It MUST NOT interrupt playback.

Rationale: UI/UX is a top priority; a client that shows one thing and plays another is not trusted.

### IV. Rust Owns State, Drawing Only Reads It

- `ui/` is the only module that knows egui. Drawing reads view models and records `UiAction`s; it
  never calls a feature directly.
- Decisions (what to select, when to report) MUST be pure functions in `features/` or `services/`,
  callable without a window or a server.
- One question MUST have one answer: a rule used in two places is one function, not two copies.
- Colors and sizes come from the `theme` tokens.

Rationale: this is what keeps the app testable and its screens consistent with each other.

### V. Tested Next to the Code, Proven in the App

- Every behaviour change MUST come with a test that fails without it, in the `#[cfg(test)]` module
  beside the code. Wire formats sent to Jellyfin MUST be pinned by a test, because the server
  accepts unknown fields silently.
- `scripts/cargo-env.sh test --locked` and `clippy --all-targets --locked -- -D warnings` MUST pass.
- A user-facing change MUST also be run and looked at in the real app before it is called done.
- Test runs against a real account MUST NOT move its resume points or change its remembered state
  unless the test restores them.

Rationale: a passing unit test does not prove that the right track plays.

## Security & Privacy

- mpv never sees the Jellyfin token; authenticated URLs go through the loopback proxy.
- Session and settings files stay in the user's configuration directory with mode 0600.
- Tokens, server addresses, user ids and titles from a real library MUST NOT appear in tracked
  files, including specs, tests and screenshots.

## Development Workflow & Quality Gates

- A feature goes through specify, clarify, plan, tasks and analyze before implementation. Analysis
  findings are fixed in the documents before code is written.
- The plan's Constitution Check lists each principle and how the design meets it.
- User-facing changes are shown to the owner before they are committed. Nothing is committed or
  pushed without the owner's request.
- Errors are `thiserror` enums and are never swallowed silently in new code. Formatting is rustfmt,
  edition 2024, with the toolchain pinned in `rust-toolchain.toml`.

## Governance

- This constitution wins over other project documents where they disagree. `AGENTS.md` holds the
  day-to-day guidance and the module map.
- An amendment changes this file, states its reason in the commit, and raises the version: MAJOR for
  removing or redefining a principle, MINOR for a new principle or section, PATCH for wording.
- Every plan and review checks compliance. A justified exception is recorded in the plan's
  Complexity Tracking table.

**Version**: 1.0.0 | **Ratified**: 2026-12-26 | **Last Amended**: 2026-12-26
