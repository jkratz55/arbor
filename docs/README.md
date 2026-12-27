# Arbor · Native Git client

Product design and implementation brief · 27 December 2026 UTC · [Implementation record](07-progress.md) · [Development build](08-development-release.md) · [Actual app captures](../output/verification/README.md)

**Start with [the nine-screen walkthrough](../output/pdf/Arbor-walkthrough.pdf)** for the proposed experience. Use the top navigation or page arrows in a PDF reader that supports internal links. Pages 2–3 show the same file with two different edits. One belongs to the next commit. The other stays on disk.

![Arbor Changes view](design/changes.png)

## Product direction

Arbor is a macOS-first Git client for developers who also use the terminal and an editor. Use the latest stable Rust, a portable core and a native AppKit shell through Rust bindings. No embedded browser or web UI. AppKit, the installed Git executable, local SQLite storage, platform floor and feature priorities are design recommendations. The [architecture decisions](03-architecture.md) describe the alternatives and what to validate before investing in the shell.

Start with **commit accuracy, understandable history and local recovery**. The first useful milestone is a real local commit whose exact contents were visible before submission and verified afterward. Prioritize the ability to inspect work from other tools, recover an earlier tip and operate conventional Git worktrees. Keep hosted reviews, agent orchestration and automated workflows off the critical path.

## Reading guide

| Document | What it answers |
|---|---|
| [01 · Market research](01-market-research.md) | How nine competitors organize Git work, their feature coverage, business models, limitations and the evidence behind eight design decisions |
| [02 · Product and UX](02-product-and-ux.md) | Release boundaries, nine screen contracts, layouts, controls, keyboard access, state changes, copy and failure paths |
| [03 · Architecture](03-architecture.md) | Rust toolchain policy, native stack, source layout, ports, model types, concurrency, privacy and durability |
| [04 · Git contracts](04-git-contracts.md) | Ten implementation contracts covering trust, commands, edge cases, preconditions, verification and recovery |
| [05 · Agent plan](05-agent-plan.md) | 41 work packages with task IDs, dependencies, owners, outputs, acceptance evidence and handoff template |
| [06 · Verification](06-verification.md) | 16 acceptance suites, reproducible example repository, performance targets, safety and release criteria |
| [07 · Implementation record](07-progress.md) | Work packages, test coverage and remaining limitations |
| [08 · Development release](08-development-release.md) | Workflows, recovery, settings, packaging and rollback |
| [09 · Moderated acceptance](09-usability.md) | Session order, prompts, independent checks and a blank scorecard |

The walkthrough uses sample data and linked screens. It is a design reference without a running Git engine. The market review uses published material and issue discussions. Usability results and performance targets still need testing. See the implementation record for tested behavior.

## Working application

Start with the [build guide](../README.md) to run Arbor or reproduce the native checks. Use the [current package record](07-progress.md#current-build) to identify remaining work and the [test catalog](06-verification.md) to verify changes. The historical planning material describes the target experience. The [captured application screens](../output/verification/README.md#native-content-captures) show the running development build.
