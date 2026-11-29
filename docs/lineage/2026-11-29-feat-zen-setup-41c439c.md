---
type: Lineage
title: "The doc homes exist"
description: "Lineage of zen generation feat/zen-setup: complete, 8 of 8 promises kept or accepted."
tags: [lineage]
generated:
  by: process:zen
  at: "2026-11-29T07:59:35Z"
outcome: complete
branch: feat/zen-setup
started: 2b427824d8f66e192c3ef4c8de52819e224b4017
head: 6b2b7d3fc118471cc0ff3fe48e5a27032a335f28
---

## Goal

The doc homes exist

Ticket: none · Branch: feat/zen-setup
Review: yes
Follows: none · Why now: owner asked to set up zen in the home repo and the repos it controls (2026-11-28); answers 2026-11-29

## Promises

From the last check: Generated 2026-11-29T07:59:35Z by zen.sh at HEAD 6b2b7d3f.

- kept: Vision with Problem, Goal, Non-goals, Frame and Stakeholders
- kept: Summary with the parts (each with its code folder), how they connect and Where docs live
- kept: The ADRs live in docs/decisions/ beside a log (D<n>) that also holds the decisions taken but not written down; docs/adr/ is gone
- kept: The words live in docs/domain/glossary.md; CONTEXT.md is gone
- kept: No doc links to the old homes
- kept: Resources: each external source with link, purpose, when to read
- kept: AGENTS.md has a Lessons section
- kept: memory.md names what runs now and the first goal after this

## Deferred

none

## Lessons

- A drafting child on its own branch cannot run zen check (goal.md names feat/zen-setup); the lead runs it after the merge.
- Decisions about shipped behaviour (D11/D12) must be read from the code and the plan's later rounds, not from the agent's earlier recommendation: the review caught D12 recorded as an open proposal although the code already falls back.
- Moving the ADR folder and the glossary file breaks relative links in files nobody named (docs/architecture-fork.md); a grep for the old path is the check.

## Feedback

"seems good to me i think." (owner, 2026-11-29)

## MR

none
