# The doc homes exist

Ticket: none · Branch: feat/zen-setup
Review: yes
Follows: none · Why now: owner asked to set up zen in the home repo and the repos it controls (2026-11-28); answers 2026-11-29

## Done when

- [ ] Vision with Problem, Goal, Non-goals, Frame and Stakeholders — check: `for h in Problem Goal Non-goals Frame Stakeholders; do grep -q "^## $h" docs/vision.md || exit 1; done`
- [ ] Summary with the parts (each with its code folder), how they connect and Where docs live — check: `grep -q "^## Where docs live" docs/README.md`
- [ ] The ADRs live in docs/decisions/ beside a log (D<n>) that also holds the decisions taken but not written down; docs/adr/ is gone — check: `test ! -e docs/adr && test -s docs/decisions/0007-a-stop-names-what-it-stops.md && grep -q "^| D1 " docs/decisions/README.md`
- [ ] The words live in docs/domain/glossary.md; CONTEXT.md is gone — check: `test ! -e CONTEXT.md && test -s docs/domain/glossary.md`
- [ ] No doc links to the old homes — check: `! git grep -n -E "docs/adr|CONTEXT\.md" -- '*.md' ':!CHANGELOG.md' ':!.work'`
- [ ] Resources: each external source with link, purpose, when to read — check: `test -s docs/resources/README.md`
- [ ] AGENTS.md has a Lessons section — check: `grep -q "^## Lessons" AGENTS.md`
- [ ] memory.md names what runs now and the first goal after this — check: `grep -qi "first goal" .work/zen/memory.md`

## Plan

- [x] 1. Branch, zen start, goal.md — doer: self
- [ ] 2. git mv docs/adr and CONTEXT.md, fix links; draft the docs from the owner's answers, the survey and the repo; inferred statements marked — doer: child
- [ ] 3. Review round (other model family), reports/review.md — doer: child
- [ ] 4. Gate 1: parts, goal, Frame shown to the owner — doer: self

## Lessons

<!-- what this generation learned, written while fresh, or none: <reason>; zen.sh check fails while this holds only a comment -->

## Feedback

<!-- filled at close with the owner's words: how it went, what to change; zen.sh lineage fails while this holds only a comment -->

## Where it stands

Step 2 merged (59721575). Next: review round, Gate 1.
