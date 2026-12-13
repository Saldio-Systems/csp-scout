---
name: "adr"
description: "Write, update or supersede Architecture Decision Records in docs/adr/. Use when the user asks for an ADR, when a change makes an architecture decision (new service, dependency or storage engine, data model, security or privacy model, API contract, deployment shape, anything costly to reverse), when a change would contradict an accepted ADR, or when work deviates from the decisions in PLAN.md."
---

# Architecture Decision Records

ADRs live in `docs/adr/`. The rules (file naming, statuses, immutability, index) are in `docs/adr/README.md`, the format in `docs/adr/template.md`. Read both before writing.

## 1. Check the existing decisions

Read the index in `docs/adr/README.md` and every ADR whose title touches the change. The step is done when you can name each accepted ADR the change relies on or conflicts with.

If the change conflicts with an accepted ADR, stop and tell the user which ADR and how. The way forward is a new ADR that **supersedes** it, decided by the user.

## 2. Decide whether an ADR is needed

An ADR is needed when the decision constrains future work and is costly to reverse: a new service or dependency with runtime weight, a storage or schema strategy, the security or privacy model, an API contract, how the system is deployed, or a deliberate deviation from PLAN.md. Bug fixes, refactors inside a module and library upgrades within a major version need none.

## 3. Write it

1. Number: highest existing number + 1, four digits. File: `docs/adr/NNNN-kebab-case-title.md`, copied from `template.md`.
2. Status `Proposed` and today's date. Set `Accepted` only after the user agrees with the decision.
3. Fill the sections:
   - **Context:** the forces and constraints, with the real numbers and names from the code, PLAN.md or measurements. Link related ADRs.
   - **Decision:** "We will …" in one or two sentences, then the concrete rules that follow from it.
   - **Consequences:** positive, negative and follow-ups. Every ADR names at least one real cost.
   - **Alternatives considered:** each serious option with the reason it lost.
4. Write only facts you can point to. Where a reason or number is unknown, write that it is unknown or ask the user.
5. Add a row to the index table in `docs/adr/README.md`.

Keep an ADR to about one page, in English.

## 4. Supersede an accepted ADR

1. Write the new ADR as in step 3; its Context links the old one and says what changed.
2. In the old ADR change only the status line: `Superseded by [NNNN](NNNN-title.md)`.
3. Update both rows in the index.

## Done

The step is done when the ADR file exists, the index lists it with the correct status, every relative link resolves, and a superseded ADR points to its successor.
