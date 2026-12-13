# 0000. Record architecture decisions

- Status: Accepted
- Date: 2026-12-13

## Context

The architecture decisions of CSP Scout so far live in one table in [PLAN.md](../../PLAN.md) §1, with one line of rationale each, and in deviations noted next to individual tasks. That is enough to build the MVP, but not enough to tell later why an option was rejected, which constraints still hold, or whether a change contradicts an earlier decision. Humans and coding agents both change this code.

## Decision

We record every architecture decision as an ADR in `docs/adr/`, following the rules in [README.md](README.md) and the format in [template.md](template.md). Agents follow `.agents/skills/adr/SKILL.md`, which `AGENTS.md` points to.

## Consequences

- Positive: the reasoning behind a decision survives the people and sessions that made it. A change that conflicts with an accepted ADR is visible as such.
- Negative: a decision takes a short document and a review instead of a line in the plan.
- Follow-ups: ADRs 0001–0008 capture the decisions already made during the MVP. PLAN.md keeps the task list and its summary table; the ADRs hold the reasoning.

## Alternatives considered

- **Keep the table in PLAN.md** – no room for alternatives and consequences, and the plan mixes decisions with tasks.
- **Wiki or issue tracker** – lives outside the repository, so it does not change together with the code and agents do not see it.
