# Architecture

## Goals

- One `wefton` executable. No Node.js inside wefton.
- Source-file size is warn-only: a file over 800 lines prints a `check-size` WARN and never fails; there is no enforced line cap.
- Modular crates with one job each and named extension points.
- Per-OS isolation behind one backend trait: MXC ProcessContainer on Windows, bubblewrap on Linux.
- Low resource use: nothing resident when idle unless no lighter option exists.
- Every current user-facing feature is kept.

## Layers

| Layer | May depend on | Responsibility |
| --- | --- | --- |
| foundation | none | Defines shared boundary values and diagnostics. |
| contracts | foundation | Defines portable records and wire contracts. |
| ports | foundation, contracts | Defines traits for capabilities and services. |
| domain | foundation, contracts, ports, domain | Contains pure rules evaluated from supplied evidence. |
| orchestration | foundation, contracts, ports, domain, orchestration | Coordinates use cases through ports. |
| adapter | foundation, contracts, ports, adapter | Implements ports and performs side effects. |
| app | foundation, contracts, ports, domain, orchestration, adapter | Composes the application and performs side effects. |
| dev | all eight layers | Holds development tools. |

architecture/crate-map.json is the single source of truth for crates, layers and allowed edges. Change it through a leader-reviewed map revision; never introduce a hidden edge.

## Gates

Run `cargo xtask check-size`, `cargo xtask check-layers`, `cargo xtask check-src`, or `cargo xtask check` from the workspace root. `check` runs formatting, clippy, tests and all three architecture gates; `--frozen` and `--require-all` are optional.

- check-size a: Enumerate tracked and unignored files; fail on enumeration errors, an empty list or submodules.
- check-size b: Classify file names and fail on unclassified types.
- check-size c: Count physical lines as described below.
- check-size d: Warn above the 800-line target (size never fails) and fail on unreadable files.
- check-size e: Validate symlink targets and skip only enumerated targets inside the root.
- check-size f: Require at least one counted file after skips.
- check-size g: Report a summary and relative paths.
- M0: Validate required map keys, crate fields, layers, kinds and relative paths.
- M1: Require the supported map schema.
- M2: Require the fixed layer table.
- M3: Validate unique crate names and paths, dependency names and keyed edges.
- M4: Enforce allowed edges and reasons for same-layer edges.
- M5: Reject cycles in the map graph.
- M6: Require exactly one shipped binary, wefton in app.
- L1: Match workspace packages and manifest paths to the map.
- L2: Require internal normal dependencies in the map.
- L2b: Reject stale map dependencies.
- L3: Match conditional dependencies and their cfg expressions.
- L4: Restrict internal dev dependencies to allowed layers or dev crates.
- L5: Reject internal build dependencies.
- L6: Reject registry copies of workspace packages and path dependencies outside the workspace.
- L7: Report missing map crates; fail with `--require-all`.
- L8: Match map kind to targets and restrict binary packages.
- S1: Reject unsafe and include macros in scanned layers.
- S2: Reject filesystem, process, network, OS and environment paths and clock calls in contracts, ports, domain and orchestration.
- S3: Reject process and network paths in foundation.
- S4: Reject build scripts in scanned layers.

## File size

Size is warn-only and never blocks a merge: over 800 lines prints a WARN, and there is no FAIL for size. `check-size` counts newline bytes plus one for a nonempty final unterminated line, in counted file types enumerated by Git.

## Builds

- Linux: see [build-env/README.md](../build-env/README.md).
- Windows VM: see [build-env/README.md](../build-env/README.md).
- Agent sandbox: see [build-env/README.md](../build-env/README.md).

The [MCP stdio entry](extending/mcp-tool.md) offers typed retrieval tools and selected CLI groups for the session role.

<!-- generated:begin -->
## Crate graph

| Name | Path | Layer | Kind | Platforms | Areas | Deps | Job |
| --- | --- | --- | --- | --- | --- | --- | --- |
| wefton-gateway | crates/gateway | adapter | lib | all | models | wefton-foundation | Host the model gateway. |
| wefton-foundation | crates/foundation | foundation | lib | all | shared-core, security, transports, audit-storage, sign-in | — | Define validated boundary values and secret-safe diagnostics. |
| wefton-contracts | crates/contracts | contracts | lib | all | shared-core, transports, sessions, isolation, shared-process, updates, agents, usage-limits, tasks-messages, setup, release | wefton-foundation | Define portable wire and lifecycle records without executing operations. |
| wefton-state-ports | crates/state-ports | ports | lib | all | audit-storage, security, shared-core, sign-in | wefton-foundation, wefton-contracts | Define identity-pinned durable-state access contracts. |
| wefton-execution-ports | crates/execution-ports | ports | lib | all | isolation, shared-process, transports, sign-in, shared-core | wefton-foundation, wefton-contracts | Define bounded execution and platform-observation contracts. |
| wefton-feature-ports | crates/feature-ports | ports | lib | all | setup, sign-in, sessions, review, tasks-messages, usage-limits, skills, doctor-maintenance, updates, images, isolation, cli-shell, audit-storage, server-mcp, plugins, models, projects, agents, security, release, shared-process, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports | Define injectable caller-facing contracts for project-scoped feature use cases. |
| wefton-policy-rules | crates/policy-rules | domain | lib | all | security, shared-core, projects, updates | wefton-foundation, wefton-contracts | Evaluate authorization and effective policy from supplied evidence. |
| wefton-model-rules | crates/model-rules | domain | lib | all | models | wefton-foundation, wefton-contracts, wefton-feature-ports | Validate model selection, routing and cost policies. |
| wefton-plugin-rules | crates/plugin-rules | domain | lib | all | plugins, shared-core | wefton-foundation, wefton-contracts | Validate runtime manifests and plugin lifecycle transitions. |
| wefton-task-rules | crates/task-rules | domain | lib | all | tasks-messages | wefton-foundation, wefton-contracts | Evaluate legal task and message state transitions. |
| wefton-dispatcher-rules | crates/dispatcher-rules | domain | lib | all | tasks-messages | wefton-contracts | Rule-based dispatcher: dependency, difficulty tiers, routing, reviewer and telemetry. |
| wefton-session-rules | crates/session-rules | domain | lib | all | sessions, transports, shared-core | wefton-foundation, wefton-contracts, wefton-mods | Evaluate turn, context and recovery decisions from supplied evidence. |
| wefton-usage-rules | crates/usage-rules | domain | lib | all | usage-limits | wefton-foundation, wefton-contracts, wefton-feature-ports | Normalize and evaluate usage, accounting and pacing snapshots. |
| wefton-skill-rules | crates/skill-rules | domain | lib | all | skills, shared-core | wefton-foundation | Validate, rank and describe authorized skill content. |
| wefton-isolation-rules | crates/isolation-rules | domain | lib | all | isolation, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports | Construct effective isolated-launch policy from authorized inputs. |
| wefton-review-rules | crates/review-rules | domain | lib | all | review, shared-core, agents | wefton-foundation, wefton-contracts | Evaluate review directives, evidence and rework policy. |
| wefton-setup-rules | crates/setup-rules | domain | lib | all | setup | wefton-foundation, wefton-contracts, wefton-feature-ports | Evaluate resumable setup questions and screen state. |
| wefton-environment-rules | crates/environment-rules | domain | lib | all | images, projects, updates | wefton-foundation, wefton-contracts | Evaluate runtime channel and native catalog data. |
| wefton-mods | crates/mods | domain | lib | all | sessions | wefton-foundation, wefton-state-ports | Check working-style mods as pure data (texts and settings, no code); pack IO goes through the state-ports mod store. |
| wefton-setup | crates/setup | orchestration | lib | all | setup | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-setup-rules, wefton-skill-rules | Coordinate confirmed setup and installation through owner services. |
| wefton-sign-in | crates/sign-in | orchestration | lib | all | sign-in | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-policy-rules, wefton-isolation-rules | Coordinate selected-runtime authentication and its protected state. |
| wefton-sessions | crates/sessions | orchestration | lib | all | sessions, shared-core | wefton-agents, wefton-contracts, wefton-dispatcher-rules, wefton-execution-ports, wefton-feature-ports, wefton-foundation, wefton-messages, wefton-mods, wefton-policy-rules, wefton-review-rules, wefton-session-rules, wefton-skills, wefton-state-ports, wefton-task-rules, wefton-usage, wefton-usage-rules | Coordinate authorized session turns and crash recovery. |
| wefton-messages | crates/messages | orchestration | lib | all | tasks-messages | wefton-contracts, wefton-execution-ports, wefton-feature-ports, wefton-foundation, wefton-mods, wefton-policy-rules, wefton-review-rules, wefton-state-ports, wefton-task-rules, wefton-usage-rules | Coordinate durable task and message delivery and settlement. |
| wefton-review | crates/review | orchestration | lib | all | review | wefton-agents, wefton-contracts, wefton-execution-ports, wefton-feature-ports, wefton-foundation, wefton-isolation-rules, wefton-messages, wefton-mods, wefton-policy-rules, wefton-review-rules, wefton-state-ports, wefton-usage | Coordinate independent verification, review packets and fix rounds. |
| wefton-agents | crates/agents | orchestration | lib | all | agents, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-isolation-rules, wefton-policy-rules, wefton-model-rules, wefton-messages, wefton-usage | Coordinate agent roster, dispatch, leadership and project runners. |
| wefton-projects | crates/projects | orchestration | lib | all | projects, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-policy-rules, wefton-environment-rules, wefton-mods | Coordinate project worktrees and environment requests. |
| wefton-usage | crates/usage | orchestration | lib | all | usage-limits | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-usage-rules, wefton-model-rules, wefton-isolation, wefton-policy-rules | Coordinate saved usage collection, accounting and leader notices. |
| wefton-skills | crates/skills | orchestration | lib | all | skills, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-skill-rules | Coordinate approved skill versions, indexes and distribution. |
| wefton-models | crates/models | orchestration | lib | all | models, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-model-rules, wefton-review, wefton-usage-rules, wefton-plugin-rules, wefton-usage | Coordinate model discovery, routing and run-scoped gateway use. |
| wefton-plugins | crates/plugins | orchestration | lib | all | plugins | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-plugin-rules, wefton-policy-rules | Coordinate discovery, approval and probing of runtime plugins. |
| wefton-artifacts | crates/artifacts | orchestration | lib | all | images, updates | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-environment-rules, wefton-policy-rules | Coordinate verified runtime artifacts from preparation through version switching and rollback. |
| wefton-maintenance | crates/maintenance | orchestration | lib | all | doctor-maintenance | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-environment-rules, wefton-policy-rules, wefton-agents | Coordinate diagnostic, repair and retention passes through owner services. |
| wefton-lifecycle | crates/lifecycle | orchestration | lib | all | shared-process | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports | Coordinate application supervision, relaunch admission and platform lifecycle through ports. |
| wefton-isolation | crates/isolation | orchestration | lib | all | isolation, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-isolation-rules | Coordinate authorized launch planning and backend selection. |
| wefton-service | crates/service | orchestration | lib | all | shared-core, security, server-mcp | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-policy-rules, wefton-session-rules, wefton-agents | Coordinate authorized service opening and stateful policy decisions. |
| wefton-storage | crates/storage | adapter | lib | all | audit-storage, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports | Provide durable collections, audit records and backup I/O. |
| wefton-host-state | crates/host-state | adapter | lib | all | security, shared-core, sign-in, setup, skills, release, server-mcp, sessions | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports | Provide identity-pinned host filesystem, protected-state access and OS install/registration records. |
| wefton-process | crates/process | adapter | lib | all | shared-process, shared-core, projects, transports | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-host-state | Provide bounded native process supervision and platform events. |
| wefton-encoding | crates/encoding | adapter | lib | all | skills | wefton-foundation, wefton-state-ports, wefton-execution-ports, wefton-feature-ports | Provide lazy in-process CPU model encoding with explicit resource release. |
| wefton-transports | crates/transports | adapter | lib | all | transports, sessions, shared-process | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-process | Provide runtime protocol drivers over injected execution capabilities. |
| wefton-isolation-backends | crates/isolation-backends | adapter | lib | all | isolation | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-process, wefton-transports, wefton-host-state | Implement the isolated-execution contract for each supported operating system. |
| wefton-desktop | crates/desktop | adapter | lib | all | sessions | wefton-execution-ports, wefton-foundation | Run the agent display inside its own sandbox (Xvfb plus private bus plus AT-SPI tree). |
| wefton-cli | crates/cli | adapter | lib | all | cli-shell, server-mcp, skills | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports | Parse, dispatch, help and render the registered command groups of the single installed command. |
| wefton-library | crates/library | adapter | lib | all | audit-storage, shared-core | wefton-foundation, wefton-state-ports, wefton-storage | Persist the library registry and manage index directories. |
| wefton-code-index | crates/code-index | adapter | lib | all | audit-storage, isolation, shared-core | wefton-foundation, wefton-contracts, wefton-process, wefton-isolation-backends | Build and query immutable per-repository code index generations, FTS5 trigram/identifier search, exclusions, overlays, and bounded indexing. |
| wefton | crates/wefton | app | bin | all | setup, sign-in, sessions, transports, review, tasks-messages, usage-limits, skills, doctor-maintenance, updates, images, isolation, cli-shell, audit-storage, server-mcp, plugins, models, projects, agents, security, release, shared-process, shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-policy-rules, wefton-model-rules, wefton-plugin-rules, wefton-task-rules, wefton-dispatcher-rules, wefton-session-rules, wefton-usage-rules, wefton-skill-rules, wefton-isolation-rules, wefton-review-rules, wefton-setup-rules, wefton-environment-rules, wefton-setup, wefton-sign-in, wefton-sessions, wefton-messages, wefton-review, wefton-agents, wefton-projects, wefton-usage, wefton-skills, wefton-models, wefton-plugins, wefton-artifacts, wefton-maintenance, wefton-lifecycle, wefton-isolation, wefton-service, wefton-storage, wefton-host-state, wefton-process, wefton-encoding, wefton-transports, wefton-isolation-backends, wefton-cli, wefton-context-index, wefton-library, wefton-code-index, wefton-gateway, wefton-mods, wefton-desktop | Compose registered services and run the single installed command. |
| xtask | xtask | dev | bin | all | shared-core, sessions | wefton-foundation, wefton-process | Run development-only build gates and the bounded test harness. |
| wefton-context-index | crates/context-index | domain | lib | all | sessions | — | Index session sources, search them within a byte budget and report reference coverage, without I/O. |
| wefton-testkit | crates/testkit | dev | lib | all | shared-core | wefton-foundation, wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports | Share configurable dev-only test fakes for port traits and the centralized service-slot fixture. |

Crates by layer (foundation first):

```text
foundation: wefton-foundation
contracts: wefton-contracts
ports: wefton-state-ports, wefton-execution-ports, wefton-feature-ports
domain: wefton-policy-rules, wefton-model-rules, wefton-plugin-rules, wefton-task-rules, wefton-dispatcher-rules, wefton-session-rules, wefton-usage-rules, wefton-skill-rules, wefton-isolation-rules, wefton-review-rules, wefton-setup-rules, wefton-environment-rules, wefton-mods, wefton-context-index
orchestration: wefton-setup, wefton-sign-in, wefton-sessions, wefton-messages, wefton-review, wefton-agents, wefton-projects, wefton-usage, wefton-skills, wefton-models, wefton-plugins, wefton-artifacts, wefton-maintenance, wefton-lifecycle, wefton-isolation, wefton-service
adapter: wefton-gateway, wefton-storage, wefton-host-state, wefton-process, wefton-encoding, wefton-transports, wefton-isolation-backends, wefton-desktop, wefton-cli, wefton-library, wefton-code-index
app: wefton
dev: xtask, wefton-testkit
```

## Interfaces

- IF-foundation-values | Validated errors, IDs, path keys and sanitized diagnostics | wefton-foundation | wefton-contracts, wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-policy-rules, wefton-model-rules, wefton-plugin-rules, wefton-task-rules, wefton-session-rules, wefton-usage-rules, wefton-skill-rules, wefton-isolation-rules, wefton-review-rules, wefton-setup-rules, wefton-environment-rules, wefton-setup, wefton-sign-in, wefton-sessions, wefton-messages, wefton-review, wefton-agents, wefton-projects, wefton-usage, wefton-skills, wefton-models, wefton-plugins, wefton-artifacts, wefton-maintenance, wefton-lifecycle, wefton-isolation, wefton-service, wefton-storage, wefton-host-state, wefton-process, wefton-encoding, wefton-transports, wefton-isolation-backends, wefton, wefton-cli | —
- IF-contracts-values | Portable protocol, turn, activity and lifecycle value records | wefton-contracts | wefton-state-ports, wefton-execution-ports, wefton-feature-ports, wefton-policy-rules, wefton-model-rules, wefton-plugin-rules, wefton-task-rules, wefton-session-rules, wefton-usage-rules, wefton-skill-rules, wefton-isolation-rules, wefton-review-rules, wefton-setup-rules, wefton-environment-rules, wefton-setup, wefton-sign-in, wefton-sessions, wefton-messages, wefton-review, wefton-agents, wefton-projects, wefton-usage, wefton-skills, wefton-models, wefton-plugins, wefton-artifacts, wefton-maintenance, wefton-lifecycle, wefton-isolation, wefton-service, wefton-storage, wefton-host-state, wefton-process, wefton-encoding, wefton-transports, wefton-isolation-backends, wefton, wefton-cli | —
- IF-state-ports | Identity-pinned durable collections, audit and protected-state ports | wefton-state-ports | wefton-isolation-rules, wefton-setup, wefton-sign-in, wefton-sessions, wefton-messages, wefton-review, wefton-agents, wefton-projects, wefton-usage, wefton-skills, wefton-models, wefton-plugins, wefton-artifacts, wefton-maintenance, wefton-lifecycle, wefton-isolation, wefton-service, wefton-storage, wefton-host-state, wefton-process, wefton-encoding, wefton-transports, wefton-isolation-backends, wefton, wefton-cli | wefton-storage, wefton-host-state
- IF-execution-ports | Bounded process, transport, clock, HTTP and platform capability ports | wefton-execution-ports | wefton-setup, wefton-sign-in, wefton-sessions, wefton-messages, wefton-review, wefton-agents, wefton-projects, wefton-usage, wefton-skills, wefton-models, wefton-plugins, wefton-artifacts, wefton-maintenance, wefton-lifecycle, wefton-isolation, wefton-service, wefton-storage, wefton-host-state, wefton-process, wefton-encoding, wefton-transports, wefton-isolation-backends, wefton, wefton-cli | wefton-process, wefton-artifacts, wefton-transports, wefton-host-state
- IF-policy-rules | Evaluate authorization and effective policy from supplied evidence. | wefton-policy-rules | wefton-sign-in, wefton-sessions, wefton-messages, wefton-review, wefton-agents, wefton-projects, wefton-skills, wefton-plugins, wefton-artifacts, wefton-service, wefton | —
- IF-model-rules | Validate model selection, routing and cost policies. | wefton-model-rules | wefton-agents, wefton-models, wefton | —
- IF-plugin-rules | Validate runtime manifests and plugin lifecycle transitions. | wefton-plugin-rules | wefton-plugins, wefton, wefton-models | —
- IF-task-rules | Evaluate legal task and message state transitions. | wefton-task-rules | wefton-messages, wefton | —
- IF-session-rules | Evaluate turn, context and recovery decisions from supplied evidence. | wefton-session-rules | wefton-sessions, wefton-service, wefton | —
- IF-usage-rules | Normalize and evaluate usage, accounting and pacing snapshots. | wefton-usage-rules | wefton-usage, wefton, wefton-messages, wefton-models | —
- IF-skill-rules | Validate, rank and describe authorized skill content. | wefton-skill-rules | wefton-skills, wefton | —
- IF-isolation-rules | Construct effective isolated-launch policy from authorized inputs. | wefton-isolation-rules | wefton-agents, wefton-isolation, wefton, wefton-sign-in | —
- IF-review-rules | Evaluate review directives, evidence and rework policy. | wefton-review-rules | wefton-review, wefton | —
- IF-setup-rules | Evaluate resumable setup questions and screen state. | wefton-setup-rules | wefton-setup, wefton | —
- IF-environment-rules | Evaluate runtime channel and native catalog data. | wefton-environment-rules | wefton-projects, wefton-artifacts, wefton-maintenance, wefton | —
- IF-service-agents | Roster, leadership, runtime capability and admitted-work queries | wefton-feature-ports | wefton-sessions, wefton-messages, wefton-review, wefton-projects, wefton-usage, wefton-skills, wefton-models, wefton-plugins, wefton-maintenance, wefton-lifecycle, wefton-transports, wefton, wefton-artifacts, wefton-service | wefton-agents
- IF-service-sessions | Session commands, turn lifecycle and prompt assembly | wefton-feature-ports | wefton-agents, wefton-review, wefton-maintenance, wefton-lifecycle, wefton-messages, wefton-usage, wefton, wefton-models | wefton-sessions
- IF-service-messages | Task, queue, eligibility, notice acceptance and durable settlement | wefton-feature-ports | wefton-agents, wefton-sessions, wefton-review, wefton-usage, wefton-lifecycle, wefton-service, wefton, wefton-artifacts | wefton-messages
- IF-service-review | Review assignment, evidence, packets and verdict queries | wefton-feature-ports | wefton-agents, wefton-sessions, wefton-service, wefton | wefton-review
- IF-service-projects | Project records, worktrees and environment selection | wefton-feature-ports | wefton-agents, wefton-sessions, wefton-review, wefton-artifacts, wefton-isolation, wefton-maintenance, wefton-setup, wefton | wefton-projects
- IF-service-usage | Usage readings, tokens, forecasts, annotations and immutable notice bodies | wefton-feature-ports | wefton-agents, wefton-sessions, wefton-messages, wefton-models, wefton-maintenance, wefton, wefton-artifacts | wefton-usage
- IF-service-skills | Approved content versions, relevance, pages, datasets and packaging | wefton-feature-ports | wefton-agents, wefton-sessions, wefton-setup, wefton-review, wefton, wefton-cli | wefton-skills
- IF-service-models | Catalog, vendor identity, model tiers, routes and cost policies | wefton-feature-ports | wefton-agents, wefton-messages, wefton-review, wefton-setup, wefton-usage, wefton, wefton-maintenance | wefton-models
- IF-service-plugins | Runtime manifest inventory, approval and probe services | wefton-feature-ports | wefton-agents, wefton-models, wefton-artifacts, wefton-setup, wefton-maintenance, wefton-usage, wefton | wefton-plugins
- IF-service-images | Candidate verification and project environment declarations | wefton-feature-ports | wefton-projects, wefton-models, wefton-setup, wefton-artifacts, wefton-maintenance, wefton | —
- IF-service-updates | Verified version selection, staging and fenced leases | wefton-feature-ports | wefton-artifacts, wefton-isolation, wefton-sessions, wefton-setup, wefton-lifecycle, wefton-maintenance, wefton | wefton-artifacts
- IF-service-isolation | Authorized launch, mount, credential-context and egress coordination | wefton-feature-ports | wefton-agents, wefton-sessions, wefton-artifacts, wefton-models, wefton-plugins, wefton-sign-in, wefton-usage, wefton-setup, wefton-maintenance, wefton-lifecycle, wefton | wefton-isolation
- IF-service-signin | Selected login planning, status and designated credential references | wefton-feature-ports | wefton-setup, wefton-artifacts, wefton-isolation, wefton-usage, wefton | wefton-sign-in
- IF-service-lifecycle | Supervisor claim, tree liveness and verified close | wefton-feature-ports | wefton-setup, wefton-artifacts, wefton-isolation, wefton-sessions, wefton | wefton-lifecycle
- IF-service-recovery | Durable flush and reconcile requests delegated to work owners | wefton-feature-ports | wefton-lifecycle, wefton | wefton-sessions
- IF-service-setup | Confirmed setup, startup choices and installation records | wefton-feature-ports | wefton-sign-in, wefton-artifacts, wefton, wefton-setup-rules, wefton-host-state | wefton-setup
- IF-service-maintenance | Diagnostics, cleanup and scheduled maintenance requests | wefton-feature-ports | wefton-agents, wefton-lifecycle, wefton | wefton-maintenance
- IF-service-policy | Stateful approval, guard, preset and call-policy decisions | wefton-feature-ports | wefton-agents, wefton-projects, wefton-sessions, wefton-messages, wefton-review, wefton-plugins, wefton-skills, wefton-isolation, wefton-artifacts, wefton-transports, wefton | wefton-service
- IF-service-intake | Fenced intake decisions, MCP server catalog and authorized service opening | wefton-feature-ports | wefton-skills, wefton-agents, wefton-review, wefton-sessions, wefton, wefton-cli | wefton-service
- IF-command-registration | One command registry and sanitized caller/output contract | wefton-feature-ports | wefton, wefton-setup, wefton-plugins, wefton-models, wefton-skills, wefton-cli | wefton-cli
- IF-encoding | Verified model preparation and lazy CPU encoding | wefton-feature-ports | wefton-skills | wefton-encoding, wefton-host-state
- IF-isolation-backend | Single spawn/probe/network_apply/exec_bounded backend trait | wefton-execution-ports | wefton-isolation, wefton-setup, wefton-maintenance, wefton-sessions, wefton-sign-in, wefton-artifacts, wefton-usage, wefton-review, wefton-lifecycle | wefton-isolation-backends
- I01 | Backend probe | wefton-execution-ports | wefton-setup, wefton-maintenance, wefton-artifacts, wefton-lifecycle, wefton-sessions, wefton-isolation, wefton-review | wefton-isolation-backends
- I02 | Backend launch and bounded execution | wefton-execution-ports | wefton-artifacts, wefton-lifecycle, wefton-sessions, wefton-sign-in, wefton-isolation | wefton-isolation-backends
- I03 | Run/session/attempt/work identity | wefton-feature-ports | wefton-isolation, wefton-artifacts, wefton-lifecycle | wefton-sessions
- I04 | Process-tree supervision and one lifecycle-exclusion claim | wefton-feature-ports | wefton-isolation, wefton-artifacts, wefton-sessions | wefton-lifecycle
- I05 | Bounded liveness and verified close | wefton-feature-ports | wefton-isolation, wefton-artifacts, wefton-sessions | wefton-lifecycle
- I06 | Immutable launch-version identity | wefton-feature-ports | wefton-isolation, wefton-lifecycle, wefton-sessions, wefton-artifacts | wefton-artifacts
- I07 | Update/use/lifecycle lease | wefton-feature-ports | wefton-isolation, wefton-lifecycle, wefton-sessions | wefton-artifacts
- I08 | Current launch/recovery authorization | wefton-feature-ports | wefton-artifacts, wefton-lifecycle, wefton-sessions | wefton-isolation, wefton-isolation-backends
- I09 | Suspend-aware clocks and resume reconciliation | wefton-feature-ports | wefton-isolation, wefton-artifacts, wefton-sessions | wefton-lifecycle
- I10 | Lifecycle events and bounded relaunch admission | wefton-feature-ports | wefton-isolation, wefton-artifacts, wefton-sessions | wefton-lifecycle
- I11 | Recovery flush and durable commit | wefton-feature-ports | wefton-lifecycle | wefton-sessions
- I12 | Recovery reconcile and replay safety | wefton-feature-ports | wefton-lifecycle | wefton-sessions
- I13 | Registration inventory contract with unavailable generic writer | wefton-feature-ports | wefton-lifecycle, wefton-artifacts, wefton-sessions | wefton-setup
- I-BINDING | Project runtime and source-binding roster | wefton-feature-ports | wefton-usage, wefton-messages, wefton-models | wefton-agents
- I-CAPABILITY | Evidenced runtime/version mode capabilities | wefton-feature-ports | wefton-usage, wefton-sessions, wefton-artifacts, wefton-skills, wefton-models | wefton-agents
- I-LAUNCH | Effective identity and selected credential launch context | wefton-feature-ports | wefton-usage | wefton-isolation
- I-READ | Normalized quota rows, episodes, provenance and attempt health | wefton-feature-ports | wefton-usage, wefton-sessions, wefton-models | wefton-usage
- I-HEALTH | Immutable read-health candidates | wefton-feature-ports | wefton-messages, wefton-usage, wefton-models | wefton-usage
- I-TOKEN | Committed contribution cursors and unknown-preserving token coverage | wefton-feature-ports | wefton-usage, wefton-messages, wefton-models | wefton-usage
- I-ELIGIBILITY | One bounded local queue/dispatch snapshot | wefton-feature-ports | wefton-usage | wefton-messages
- I-LIFECYCLE | Existing lifecycle ticks, leader and active-work evidence | wefton-feature-ports | wefton-usage | wefton-sessions
- I-FORECAST | One scoped saved-series forecast | wefton-feature-ports | wefton-usage, wefton-models | wefton-usage
- I-UNUSED | Timestamped unused/paused/unavailable annotations | wefton-feature-ports | wefton-usage, wefton-models | wefton-usage
- I-PACING | Usage pacing candidates | wefton-feature-ports | wefton-messages, wefton-usage, wefton-sessions, wefton-models | wefton-usage
- I-DELIVERY | Durable local acceptance and per-key presentation receipts | wefton-feature-ports | wefton-usage | wefton-messages
- IF-message-recovery | Owner journal flush and legal message/task settlement | wefton-feature-ports | wefton-sessions | wefton-messages
- D-TIERS | Canonical model tier classification and human policy projection | wefton-feature-ports | wefton-models, wefton-model-rules, wefton, wefton-cli | wefton-models
- D-CHOICE | Immutable proposed and admitted task/run choice evidence | wefton-feature-ports | wefton-agents, wefton-messages, wefton-sessions, wefton-review, wefton-models, wefton-model-rules, wefton, wefton-cli | wefton-models
- D-BATCH-PLAN | Immutable normalized proposed batch plan and evidence | wefton-feature-ports | wefton-models, wefton-model-rules, wefton-usage, wefton-usage-rules | wefton-models
- D-BATCH-CHECK | Immutable per-window conditional batch advice and optional money estimates | wefton-feature-ports | wefton-usage, wefton-usage-rules, wefton-models, wefton-agents, wefton-messages, wefton-sessions, wefton-review, wefton, wefton-cli | wefton-usage
- IF-os-event-source | Clock observations and lifecycle notices without native event subscription | wefton-execution-ports | wefton-lifecycle | wefton-process
- D-TUNING | Model and effort tuning view, audited picks and human pins and caps | wefton-feature-ports | wefton-cli, wefton | wefton-models
- IF-review-ledger | Read the S13a quality ledger page by page with its pending continuation | wefton-review | wefton-models | —
- IF-context-index | Source set, references, search, coverage and bundle over supplied bytes | wefton-context-index | wefton | —

## Isolation backends

- windows-mxc | windows | default | wefton-isolation-backends | src/win_launch.rs
- linux-bubblewrap | linux | first | wefton-isolation-backends | src/linux_bubblewrap.rs

## Extension points

- EXT-runtime | Runtime registration | wefton-plugin-rules | assets/runtimes/registry.json, crates/plugin-rules/tests/it/u_c_registry_reader.rs, crates/contracts/src/acp_manifest_facts.rs | [docs/extending/runtime.md](../docs/extending/runtime.md)
- EXT-command | Trace an installed CLI command | wefton-cli | crates/feature-ports/src/commands/catalog/optimize.rs, crates/feature-ports/src/commands/catalog.rs, crates/wefton/src/lib.rs, crates/wefton/src/commands/mod.rs, crates/cli/src/compose.rs, crates/cli/src/help_detail.rs, crates/wefton/tests/it/golden.rs | [docs/extending/command.md](../docs/extending/command.md)
- EXT-setup-screen | Check a setup question | wefton-setup-rules | crates/feature-ports/src/setup.rs, crates/setup-rules/src/engine.rs, crates/setup-rules/src/i18n.rs, assets/setup/screens.json, crates/setup-rules/tests/it/acceptance_i18n.rs, crates/setup-rules/tests/it/acceptance.rs | [docs/extending/setup-screen.md](../docs/extending/setup-screen.md)
- EXT-skill | Ship a leader skill | wefton-skills | assets/skills/wefton/SKILL.md, assets/skills/wefton-leader/SKILL.md, assets/skills/catalog.json, assets/skills/trigger-prompts.jsonl, crates/setup/src/setup_skills/embedded_tiers.rs, crates/setup/src/setup_skills/embedded.rs, crates/skills/tests/it/content_contract.rs, crates/wefton/tests/it/sr_pm16_acceptance.rs | [docs/extending/skill.md](../docs/extending/skill.md)
- EXT-isolation-backend | Check backend selection | wefton-isolation-backends | crates/isolation-backends/src/backend_registry.rs, crates/isolation-backends/src/linux_bubblewrap.rs, crates/isolation-backends/tests/it/backend_conformance.rs | [docs/extending/isolation-backend.md](../docs/extending/isolation-backend.md)
- EXT-usage-reader | Parse a quota reply | wefton-usage-rules | assets/usage/source_families.json, crates/usage-rules/tests/it/acceptance_read_parse.rs, crates/usage-rules/src/read_parse.rs, crates/usage-rules/src/source_extension.rs, crates/usage-rules/src/answers.rs | [docs/extending/usage-reader.md](../docs/extending/usage-reader.md)
- EXT-reminder | Change a usage pace reminder | wefton-usage | crates/usage/src/pacing_compose/reminders.rs, crates/usage/src/pacing_compose.rs, crates/usage-rules/tests/it/acceptance_pace_line.rs | [docs/extending/reminder.md](../docs/extending/reminder.md)
- EXT-native-runtime | Native acquisition | wefton-artifacts | crates/wefton/src/app_entry/runtime_install.rs, crates/artifacts/src/native_release.rs, crates/artifacts/tests/it/u_c4_artifacts_b2_native_release.rs | [docs/extending/native-runtime.md](../docs/extending/native-runtime.md)
- EXT-integrity-format | Check publisher evidence | wefton-artifacts | crates/artifacts/src/native_verify.rs | [docs/extending/integrity-format.md](../docs/extending/integrity-format.md)
- EXT-update-policy | Check saved update policy | wefton-policy-rules | crates/policy-rules/src/native_policy.rs, crates/policy-rules/tests/it/acceptance_project_native.rs | [docs/extending/update-policy.md](../docs/extending/update-policy.md)
- EXT-version-store | Verify version and lease stores | wefton-artifacts | crates/artifacts/src/native_version.rs, crates/artifacts/tests/it/u_c4_artifacts_b2_native_switch_b.rs, crates/artifacts/src/native_lease.rs, crates/artifacts/src/native_lease/u_c4_n01_native_lease.rs | [docs/extending/version-store.md](../docs/extending/version-store.md)
- EXT-linux-capability | Check a Linux prerequisite | wefton-isolation-backends | crates/isolation-backends/src/linux_probe.rs, crates/isolation-backends/tests/it/u_c5_isolation_backends_a_linux_probe.rs | [docs/extending/linux-capability.md](../docs/extending/linux-capability.md)
- EXT-runtime-capability | Test a runtime capability | wefton-agents | crates/agents/src/runtime_caps.rs, crates/agents/tests/it/u_c4_agents_d_runtime_caps.rs | [docs/extending/runtime-capability.md](../docs/extending/runtime-capability.md)
- EXT-task-record | Check a task record change | wefton-messages | crates/messages/src/task_lifecycle.rs, crates/messages/src/tasks_messages/recovery_journal.rs, crates/messages/src/tasks_messages/recovery_settlement.rs, crates/messages/tests/it/u_pm1_blocker.rs | [docs/extending/task-record.md](../docs/extending/task-record.md)
- EXT-recovery-reason | Edit a recovery message | wefton-sessions | crates/sessions/src/sessions/recovery_provider.rs, assets/locales/recovery.json, crates/sessions/tests/it/u_c4_sessions_c_recovery_provider.rs | [docs/extending/recovery-reason.md](../docs/extending/recovery-reason.md)
- EXT-health-reason | Map a usage read failure | wefton-usage | crates/usage/src/read_query.rs, crates/usage-rules/src/read_parse.rs, crates/usage/src/health.rs, crates/usage/src/health/episodes.rs, crates/usage/tests/it/u_c4_usage_d_health.rs | [docs/extending/health-reason.md](../docs/extending/health-reason.md)
- EXT-usage-query | Change a scoped usage query | wefton-usage | crates/usage/src/pacing_compose/quota/live.rs, crates/usage/src/read_query.rs, crates/isolation/src/usage_source.rs, crates/usage/tests/it/support/usage_reading_day.rs, crates/usage/tests/it/acceptance.rs, crates/wefton/tests/it/sandbox_limits_scoped_tools.rs | [docs/extending/usage-query.md](../docs/extending/usage-query.md)
- EXT-forecast-strategy | Check a forecast strategy | wefton-usage-rules | crates/usage-rules/src/forecast.rs, crates/usage-rules/src/forecast_strategy.rs, crates/usage-rules/tests/it/forecast_strategies.rs | [docs/extending/forecast-strategy.md](../docs/extending/forecast-strategy.md)
- EXT-usage-locale | Format usage status | wefton-usage-rules | crates/wefton/src/app_entry/usage_status.rs, crates/usage-rules/src/present/status.rs, crates/usage-rules/src/present.rs, crates/wefton/tests/it/int_f_usage_rules_35_acceptance.rs | [docs/extending/usage-locale.md](../docs/extending/usage-locale.md)
- EXT-reminder-threshold | Check the pace threshold | wefton-usage-rules | crates/usage-rules/src/pace_line.rs, crates/usage-rules/tests/it/acceptance_pace_line.rs | [docs/extending/reminder-threshold.md](../docs/extending/reminder-threshold.md)
- EXT-unused-state | Classify unused capacity | wefton-usage-rules | crates/contracts/src/usage_outcome_records.rs, crates/usage-rules/src/unused.rs, crates/usage-rules/tests/it/acceptance_pacing_slow.rs, crates/usage-rules/tests/it/acceptance_pacing_slow_edges.rs | [docs/extending/unused-state.md](../docs/extending/unused-state.md)
- EXT-skill-field | Preserve a vendor skill field | wefton-skill-rules | crates/skill-rules/src/format.rs, crates/skill-rules/tests/it/f_f_skill_rules_5_format.rs, assets/skills/vendor_fields.json | [docs/extending/skill-field.md](../docs/extending/skill-field.md)
- EXT-guard | Check a guard decision | wefton-service | crates/policy-rules/src/final_deny.rs, crates/policy-rules/tests/it/acceptance.rs, crates/service/src/guarded_write.rs, crates/service/tests/it/u_guarded_write.rs | [docs/extending/guard.md](../docs/extending/guard.md)
<!-- generated:end -->
