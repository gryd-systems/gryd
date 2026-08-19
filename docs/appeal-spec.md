# VERDX Appeal Specification

> The appeal path of this program. Read `docs/verdict-spec.md` first -- the vocabulary and the
> state machine live there.
> **This document describes the implementation.** Every behavior written here is exercised by
> `anchor test`, and whatever is not implemented yet is called out separately in section 10.
> If this document and the code disagree, the code is authoritative.
>
> Last updated: 2026-08-20

---

## 1. Why an appeal path exists at all

One fact our research established: **model selection is itself a source of outcome bias.**
Running 99 cases under identical instructions, procedure, and rules, the consumer-side win count
moved from 3 to 14 (roughly 5x) depending on which model was used, and a minor version bump
inside one model family moved 10 of those cases on its own.

Three of the four recommendations that follow from this are absorbed by the adjudication procedure
itself -- an approved model list, public version disclosure, and a multi-model panel of
independently prompted, separately operated models.
**The fourth one is "raise an objection when bias is suspected," and that is this appeal path.**

An appeal is not a procedure for proving that a ruling was wrong. It is a procedure for
**asking a wider panel again**. So an appeal round that leaves the round 0 ruling standing is not
a failure; it is a result.

---

## 2. Flow

```mermaid
%%{init: {'theme':'base','themeVariables':{'background':'#050506','primaryColor':'#16171A','primaryTextColor':'#EDEDEF','primaryBorderColor':'#2A2C31','lineColor':'#5A5C63','secondaryColor':'#0C0D10','tertiaryColor':'#0C0D10','mainBkg':'#16171A','nodeBorder':'#2A2C31','clusterBkg':'#0C0D10','clusterBorder':'#2A2C31','titleColor':'#EDEDEF','edgeLabelBackground':'#050506','textColor':'#EDEDEF','noteBkgColor':'#0C0D10','noteTextColor':'#EDEDEF','noteBorderColor':'#B3261E','errorBkgColor':'#B3261E','errorTextColor':'#EDEDEF','fontFamily':'Spectral, Geist, ui-serif'}}}%%
flowchart TD
    R0["Ruling round 0<br/>panel_size = 3"] --> FA["file_appeal<br/>deposit >= 2x"]
    FA --> OR["open_round round 1<br/>panel_size > 3 required"]
    OR --> CR["commit -> reveal"]
    CR --> Q{"revealed >= quorum?"}
    Q -->|"yes"| S1["seal_ruling<br/>Ruling round 1 created"]
    Q -->|"no"| DU["dismiss_appeal_unheard<br/>operator only"]
    S1 -.->|"if the operator never seals"| FC["force_close_appeal_round<br/>anyone, after the grace period"]
    FC --> DUO
    S1 --> RA["resolve_appeal"]
    RA --> OUT{"outcome value<br/>changed?"}
    OUT -->|"changed"| REV["Reversed<br/>heard = true"]
    OUT -->|"same value,<br/>wording differs"| MOD["Modified<br/>heard = true"]
    OUT -->|"identical"| AFF["Affirmed<br/>heard = true"]
    DU --> DUO["DismissedUnheard<br/>heard = false<br/>deposit returned<br/>round 0 ruling stays in force"]
    R0 -.->|"the round 0 ruling is never erased"| S1

    classDef seal fill:#16171A,stroke:#B3261E,stroke-width:2px,color:#EDEDEF
    class S1,REV seal
```

The dotted edge is the most important thing in this picture: **the round 0 `Ruling` stays exactly
as it is, whatever the appeal produces.**

---

## 3. Deposit doubling

```
required = docket.deposit_lamports * APPEAL_DEPOSIT_MULTIPLIER    // = 2
```

`docket.deposit_lamports` is **everything paid into that case so far**, so the doubling compounds
round over round. Filing at 0.1 SOL means a first appeal of 0.2 SOL and a second appeal of 0.6 SOL
(twice 0.1 + 0.2).

Anything short of that is rejected with `AppealDepositTooSmall` **before anything moves**.
Verified by `[negative] an under-funded appeal is refused before anything moves`
(the test files at `required - 1` and confirms the failure).

The deposit is escrowed into the `docket` PDA and added to `docket.unbudgeted_lamports`.
`open_round` moves that unallocated balance into the round's `reward_budget` and zeroes it out --
**the appeal deposit becomes the funding for the appeal panel, and there is no structure in which
the same lamports could be paid out twice.**

---

## 4. Panel widening -- no re-examination at the same size

```
if round > 0 then  panel_size > docket.last_panel_size   (otherwise AppealPanelNotWider)
```

**The same number of models looking again is not a wider look; it is a repetition of the same
line of sight.** The appeal round over a 3-member round 0 panel takes at least 5 members. The
ceiling is `MAX_PANEL_SIZE = 9`.

Verified by `[negative] the appeal panel has to be wider than the one it reviews`
(an attempt to open round 1 with 3 members -> `AppealPanelNotWider`, followed by a 5-member
round opening normally).

The appeal round also requires a **fresh operator pre-commit**. The round number is part of the
commit preimage, so the round 0 composition commitment cannot be reused for the appeal round.

---

## 5. Outcome classification -- `resolve_appeal`

This is an unpermissioned instruction. Both `Ruling` accounts are fully on chain, so the program
computes the comparison itself from stored state rather than accepting anyone's report of it.

```
prior      = (prior_ruling.verdict_kind, prior_ruling.claimant_bps)
resulting  = (ruling.verdict_kind,       ruling.claimant_bps)

resulting != prior                                          -> Reversed
resulting == prior && (ruling text hash or rationale hash differs) -> Modified
otherwise                                                   -> Affirmed
```

| outcome | `heard` | `reversed_outcome` | meaning |
|---|---|---|---|
| `Reversed` | true | true | the **outcome value** changed |
| `Modified` | true | false | the outcome value is the same, the wording changed |
| `Affirmed` | true | false | the round 0 ruling stands |
| `DismissedUnheard` | **false** | false | the wider panel **never looked at it** |
| `Withdrawn` | false | false | **see section 10 -- no instruction sets this value yet** |

**"Reversed" is defined by a change in the outcome value and nothing else.** A change in the
rationale wording is `Modified`, not `Reversed`. For `Split`, the bps figure is part of the
outcome value, so `Split:4000 -> Split:6000` **is** a reversal.

Verified by `re-hears on a wider panel and records what changed` -- a 3-member `ForClaimant`
round 0 ruling is turned into `ForRespondent` by a 5-member panel, and the test confirms
`Reversed` / `heard=true` / `reversedOutcome=true`, and then confirms that **the round 0 `Ruling`
still reads back as `ForClaimant` / `round=0` / `panel_size=3`**.

---

## 6. Appeals that never reach quorum -- `dismiss_appeal_unheard`

If the reveal deadline passes with `revealed < quorum`, the appeal round cannot produce a
conclusion.

- The appeal deposit is **returned to the `appellant`** (`has_one = appellant` pins the recipient)
- `appeal.outcome = DismissedUnheard`, `heard = false`
- **`docket.status` returns to `Sealed` and `docket.sealed_round` does not move.**
  That is, **the round 0 ruling keeps its full force.** This is the correct result -- an appeal
  that was never examined is not grounds for unsettling the ruling it targeted
- `docket.appeal_count` **stays incremented.** The attempt did happen, and leaving the counter up
  is what stops a failed appeal from being retried without limit as a way around the cap

### 6-1. When the operator abandons an appeal round -- `force_close_appeal_round`

`dismiss_appeal_unheard` can only be called by the operator. If the operator **does nothing**, the
appeal round freezes open and the bonds posted by that round's panel members stay locked. So there
is a separate path that **anyone** can call.

| | `dismiss_appeal_unheard` | `force_close_appeal_round` |
|---|---|---|
| caller | operator only | **anyone** |
| timing | right after the reveal deadline | reveal deadline + `force_close_grace` |
| quorum condition | **only when quorum was missed** | **allowed even when quorum was met** (abandonment is the condition) |
| result | `DismissedUnheard` / round 0 ruling stands / deposit returned | identical |

**`heard = false` even if panel members did reveal.** No comparable outcome value was ever
produced, and putting a resultless appeal into the denominator of the reversal rate would drag the
published figure down without a single ruling having been re-examined.
`RoundForceClosed.was_sealable` preserves the distinction between "could not, for want of quorum"
and "could have, and did not."

The label **reuses** `DismissedUnheard`. A sixth `AppealOutcome` variant was deliberately not
added: the spelling has to stay aligned with the five-value backend enum, and along the axis the
metrics actually split on (`heard`), the two cases are the same case.

---

## 7. Denominator discipline -- why `heard` is stored

```
reversal_rate = total_appeals_reversed / total_appeals_heard
```

`heard` is a **stored column**, not a filter applied at read time.
Mixing `DismissedUnheard` into the denominator **lowers the published reversal rate without a
single ruling having been looked at again.** That is not an improvement, it is contamination of
the metric.

`Bench.total_appeals_heard` and `total_appeals_reversed` are incremented only in `resolve_appeal`.
`dismiss_appeal_unheard` **touches neither of them.**

The denominator of `appeal_rate` is `total_sealed` (sealed cases), and re-sealing after an appeal
does not increment `total_sealed`.

---

## 8. Why the appeal cap is 2

```
MAX_APPEAL_ROUNDS = 2      // exceeding it yields AppealLimitReached
```

**Unlimited re-examination lets the better-funded side keep going until the panel happens to tilt
its way.** That is precisely the failure the appeal path exists to correct. Deposit doubling is
the first line of defense; the round cap is the second.

The two defenses are different in kind -- doubling raises the **cost**, the cap closes the
**possibility** itself. With doubling alone, a sufficiently wealthy party has no cap.

---

## 9. What an appeal does not do

- **It does not amend the ruling it reviews.** The round 0 `Ruling` PDA is still there and still
  readable. The seal irreversibility of `verdict-spec.md` section 9 applies unchanged along the
  appeal path
- **It does not erase dissenting opinions.** Each round's `JurorOpinion` accounts are per-round
  PDAs, so they coexist. The round 0 dissent and the appeal round dissent can be read side by side
- **It does not punish the round 0 panel.** Being reversed is not grounds for slashing a round 0
  panel member. The only slashable act is **failing to reveal** (`verdict-spec.md` section 10-2).
  Punishing a panel member for an outcome that later changed would raise the cost of dissenting
  all over again
- **It does not claim to be the more correct ruling.** It is the ruling of a wider panel, and
  nothing more than that

---

## 10. Not implemented yet (stated rather than hidden)

| item | status |
|---|---|
| `AppealOutcome::Withdrawn` | **The enum carries the value, but no instruction sets it.** The slot exists to keep the spelling aligned with the backend `AppealOutcome` vocabulary. It is where a voluntary withdrawal path by the appellant will attach when one is built |
| automatic composition of the widened panel | `open_round` takes `panel_size` as an argument. Only the widening relative to the previous round is enforced on chain; which models fill the panel is decided off chain by the bench runtime and committed through `roster_hash` |
| on-chain record of the appeal's grounds | `file_appeal` takes only the deposit and the reference to the ruling under review. It does not commit a hash of the stated grounds on chain |

**Do not describe anything in this table in the present tense in any copy.** "It can be withdrawn"
is false today.

---

## 11. Related documents

- `docs/verdict-spec.md` -- vocabulary / state machine / commit-reveal / PDAs / the 18 instructions
- `docs/security.md` -- what is verified and what is explicitly not guaranteed
- `programs/verdx-bench/src/` -- the program source; the code is authoritative over this document
- `idl/verdx_bench.json` -- the generated IDL, including account layouts and error codes
- `tests/` -- the `anchor test` suite that exercises every behavior described above
