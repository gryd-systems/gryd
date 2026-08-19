# VERDX Verdict Specification

> Subject: the on-chain program `verdx_bench` in this repository.
> **This document describes an implementation. It is not a plan.** Everything written here exists in
> the code and was exercised by 26 `anchor test` cases. Where the code and this document disagree,
> **the code is canonical.**
>
> program id `Y52J7kJcqph4PxWyru5W4eqb9pJw8FdMHxsWVM3xhLW` /
> IDL `idl/verdx_bench.json` (21 instructions)
> Last updated: 2026-08-20

---

## 0. What it is / what it is not

VERDX is an **agreed arbitration tool**. It is not a court judgment and it is not legal advice.
Adjudication is performed by **models only**; there is no human review layer.

**Premise: AI adjudication gets things wrong.** The design goal of this program is not to make it
never wrong. It is to make the fact that it was wrong **survive on-chain**. That is why minority
positions are never erased, why an inability to decide is never rounded into a win or a loss, and
why a sealed ruling is never quietly edited.

What VERDX **does not do**:

- It does not custody the disputed assets. The lamports deposited here are a **filing bond plus the
  funding source for juror rewards**, not the asset under dispute. The asset stays where it is, in
  whatever escrow protocol integrates with this program
- It does not register or vouch for who anyone is
- It does not create a market on outcomes, and it does not accept or settle wagers
- It is not insurance

---

## 1. Vocabulary -- the on-chain spelling is canonical

### 1-1. Verdict label `VerdictKind` (4 variants)

| Label | Meaning | `claimant_bps` |
|---|---|---|
| `ForClaimant` | Claimant prevails in full | always 0 |
| `ForRespondent` | Respondent prevails in full | always 0 |
| `Split` | Split. The claimant share is stated in bps | 0 to 10000 |
| `Unadjudicable` | **Cannot be adjudicated** | always 0 |

**A fifth label cannot be invented as a client-side convention.** It is a program change plus an
archive migration.

`claimant_bps` is meaningful only under `Split`. Passing a non-zero value with any other label is
rejected with `BpsOnNonSplitVerdict` -- it is **not silently clamped to 0**.
(`Outcome::new` normalizes defensively, but reveal validates the raw arguments **before**
normalization. Otherwise the program would swallow caller mistakes.)

`Split:0` and `Split:10000` are legal. `Split:0` means "the entire amount to the respondent" as a
**split decision**, and that is a different case from `ForRespondent`, because it is the result of
the panel applying a split frame at all.

### 1-2. Reason for non-adjudication `UnadjudicableReason` (3 variants)

| Reason | When |
|---|---|
| `InsufficientEvidence` | The submitted evidence does not settle the facts |
| `AmbiguousStandard` | The adjudication criteria themselves do not determine a conclusion |
| `OutOfScope` | This is not the kind of dispute this tool adjudicates |

An `Unadjudicable` outcome with no reason is rejected with `MissingUnadjudicableReason`.
**An unadjudicable finding without a reason is just a shrug**, and the entire value of this label is
that it says why. Conversely, attaching a reason to a decided label is rejected with
`ReasonOnDecidedVerdict`.

### 1-3. Case status `DocketStatus` (5 variants)

`Filed` / `UnderReview` / `Sealed` / `Appealed` / `Dismissed`

**`Dismissed` is not a verdict.** A case nobody managed to adjudicate and a case adjudicated as a
draw are different facts, and only the latter belongs in the denominator that counts sealed cases.

---

## 2. State machine

```mermaid
%%{init: {'theme':'base','themeVariables':{'background':'#050506','primaryColor':'#16171A','primaryTextColor':'#EDEDEF','primaryBorderColor':'#2A2C31','lineColor':'#5A5C63','secondaryColor':'#0C0D10','tertiaryColor':'#0C0D10','mainBkg':'#16171A','nodeBorder':'#2A2C31','clusterBkg':'#0C0D10','clusterBorder':'#2A2C31','titleColor':'#EDEDEF','edgeLabelBackground':'#050506','textColor':'#EDEDEF','noteBkgColor':'#0C0D10','noteTextColor':'#EDEDEF','noteBorderColor':'#B3261E','errorBkgColor':'#B3261E','errorTextColor':'#EDEDEF','fontFamily':'Spectral, Geist, ui-serif'}}}%%
stateDiagram-v2
    direction LR
    [*] --> Filed: file_docket
    Filed --> UnderReview: open_round
    UnderReview --> Sealed: seal_ruling
    UnderReview --> Dismissed: dismiss_docket
    Sealed --> Appealed: file_appeal
    Appealed --> UnderReview: open_round
    UnderReview --> Sealed: dismiss_appeal_unheard
    Filed --> Dismissed: withdraw_docket
    UnderReview --> Dismissed: force_close_round
    UnderReview --> Sealed: force_close_appeal_round
    Dismissed --> [*]

    note right of Dismissed
        Quorum not met. Not a verdict.
        The filing bond returns to the filer.
    end note
    note right of Sealed
        One Ruling per (docket, round).
        There is no rewrite instruction.
    end note

    classDef seal fill:#16171A,stroke:#B3261E,stroke-width:2px,color:#EDEDEF
    class Sealed seal
```

Two things in this diagram carry the design:

1. **Two arrows enter `Sealed`.** The normal seal (`seal_ruling`), and the path where an appeal round
   fails to reach quorum and so was never heard, leaving **the original ruling standing**
   (`dismiss_appeal_unheard`). The second path creates no new `Ruling` -- `docket.sealed_round` does
   not move.
2. **Exactly one arrow leaves `Sealed`, and it goes to `Appealed`.** There is no other door through
   which a ruling can be changed.

---

## 3. Case numbers

The `docket_counter` field on the `Bench` account is the only issuer of case numbers. `file_docket`
consumes the current value and applies `checked_add(1)`. Numbers therefore have **no gaps and no
collisions**. The display form (`NV-01-000123`) is derived off-chain and does not exist on-chain.

The docket PDA is seeded by that number, so a client derives the same address from the current value
of the on-chain counter.

---

## 4. PDA seed table

| Account | seeds | Count |
|---|---|---|
| `Bench` | `["bench"]` | singleton, 1 |
| `BenchRevision` | `["revision", revision: u32 LE]` | 1 per revision |
| `Juror` | `["juror", juror: Pubkey]` | 1 per juror |
| `Docket` | `["docket", docket_id: u64 LE]` | 1 per case |
| `Panel` | `["panel", docket_id: u64 LE, round: u8]` | 1 per (case, round) |
| `JurorOpinion` | `["opinion", docket_id: u64 LE, round: u8, juror: Pubkey]` | 1 per (case, round, juror) |
| `Ruling` | `["ruling", docket_id: u64 LE, round: u8]` | **1 per (case, round)** |
| `Appeal` | `["appeal", docket_id: u64 LE, round: u8]` | 1 per appeal round |

- Numeric seeds are **all little-endian**. A `u8` is the single byte as-is.
- **Every account stores its `bump`.** This removes the cost of re-deriving it and lets signer seeds
  be reconstructed by the program itself.
- `Ruling` being per-round diverges from the usual off-chain indexer shape, where a rulings table is
  keyed by `docket_id` alone. **The on-chain layout is canonical** -- an appeal not overwriting the
  original ruling is the core of this product and is not negotiable. An indexer carries a `round`
  column and treats the highest round as current.

---

## 5. The 21 instructions

`!` = writable, `S` = signer.

| # | instruction | Authority | Args | Accounts |
|---|---|---|---|---|
| 1 | `initialize_bench` | authority signs | `treasury, min_deposit_lamports, default_panel_size, juror_bond_lamports, juror_reward_bps, filed_withdraw_grace, force_close_grace` | `authority!S, bench!, system_program` |
| 2 | `update_bench_revision` | `has_one = authority` | `roster_hash, prompt_template_hash, panel_size, note_hash` | `authority!S, bench!, revision!, system_program` |
| 3 | `enroll_juror` | `has_one = authority` | `model_id_hash, lens_hash` | `authority!S, juror, bench, juror_record!, system_program` |
| 4 | `set_juror_active` | `has_one = authority` | `active` | `authorityS, bench, juror_record!` |
| 5 | `file_docket` | filer signs (**open**) | `evidence_hash, criteria_hash, dispute_class, claimant, respondent, deposit_lamports` | `filer!S, bench!, docket!, system_program` |
| 6 | `open_round` | `has_one = authority` | `panel_size, composition_commitment, commit_window, reveal_window` | `authority!S, bench, docket!, panel!, system_program` |
| 7 | `commit_opinion` | juror signs, must be seated | `commitment` | `juror!S, bench, docket, panel!, juror_record!, opinion!, system_program` |
| 8 | `reveal_opinion` | juror signs, must match `opinion.juror` | `verdict_kind, claimant_bps, reason, rationale_hash, model_fingerprint, salt` | `jurorS, opinion!, panel!, juror_record!` |
| 9 | `seal_ruling` | `has_one = authority` | `ruling_text_hash, rationale_hash, roster_hash, prompt_template_hash, composition_salt` | `authority!S, bench!, docket!, panel!, ruling!, system_program` |
| 10 | `mark_dissent` | **permissionless** | -- | `bench!, opinion!, ruling, juror_record!` |
| 11 | `dismiss_docket` | `has_one = authority` + `has_one = filer` | -- | `authorityS, filer!, bench, docket!, panel!` |
| 12 | `file_appeal` | appellant signs (**open**) | `deposit_lamports` | `appellant!S, bench, docket!, prior_ruling, appeal!, system_program` |
| 13 | `resolve_appeal` | **permissionless** | -- | `bench!, appeal!, prior_ruling, ruling` |
| 14 | `dismiss_appeal_unheard` | `has_one = authority` + `has_one = appellant` | -- | `authorityS, appellant!, bench, docket!, panel!, appeal!` |
| 15 | `slash_absent_juror` | **permissionless** + treasury pinned | -- | `treasury!, bench, opinion!, panel, juror_record!` |
| 16 | `claim_juror_bond` | juror signs, must match `opinion.juror` | -- | `juror!S, opinion!, panel` |
| 17 | `claim_juror_reward` | juror signs, must match `opinion.juror` | -- | `juror!S, opinion!, docket!, ruling!` |
| 18 | `sweep_docket_residue` | `has_one = authority` + treasury pinned | -- | `authorityS, treasury!, bench, docket!, ruling!` |
| 19 | `withdraw_docket` | filer signs + `has_one = filer` | -- | `filer!S, bench, docket!` |
| 20 | `force_close_round` | **permissionless** | -- | `closerS, filer!, bench, docket!, panel!` |
| 21 | `force_close_appeal_round` | **permissionless** | -- | `closerS, appellant!, bench, docket!, panel!, appeal!` |

**"Permissionless" does not mean unchecked.** For 10, 13 and 15 the program reads on-chain state and
**computes the result itself**. There is no value for the caller to assert, so anyone may call them
and the outcome is the same. Gating a computation that yields the same answer no matter who invokes
it would only create a censorship point.

The `treasury!` account must equal `bench.treasury` (`TreasuryMismatch`). Refund recipients are
pinned by `has_one` to `docket.filer` and `appeal.appellant`.

---

## 6. commit-reveal

### 6-1. Juror commitment preimage (byte order as written)

```
sha256(
    "verdx:opinion:v1"          16 B   domain tag
    verdict                      4 B   [kind_tag u8][claimant_bps u16 LE][reason_tag u8]
    rationale_hash              32 B
    model_fingerprint           32 B
    salt                        32 B
    juror_pubkey                32 B
    docket_id                    8 B   u64 LE
    round                        1 B
)
```

- **`kind_tag` and `reason_tag` are hand-assigned, not derived from declaration order.**
  Had they been `as u8`, reordering the enum would make **every already published commitment fail to
  match its own reveal**.
  `ForClaimant=1 ForRespondent=2 Split=3 Unadjudicable=4` /
  `none=0 InsufficientEvidence=1 AmbiguousStandard=2 OutOfScope=3`
- **The reason is inside the commitment.** Otherwise a juror could keep the same label, watch which
  way the panel is leaning, and swap the reason at reveal time.
- **`docket_id` and `round` pin the domain.** Without them a round 0 commitment could be replayed
  into an appeal round, which would amount to locking in a position before the appeal panel even
  exists.

`reveal_opinion` has **the program recompute** this hash and compare it against `opinion.commitment`.
A mismatch is `CommitmentMismatch`.

### 6-2. Phase discipline

| Phase | Condition |
|---|---|
| commit | `now <= commit_deadline` **and** `panel.committed < panel_size` |
| reveal | (`now > commit_deadline` **or** all seats filled) **and** `now <= reveal_deadline` |
| seal | (`now > reveal_deadline` **or** every committer has revealed) **and** `revealed >= quorum` |

**Reveal only opens once the commit phase is over.** Otherwise a late juror could read the votes
already made public and commit to the same position, which turns the commit scheme into decoration.
Once every seat is filled no further commitment is possible, so opening reveal early at that moment
leaks nothing.

### 6-3. Operator pre-commitment -- commit-reveal applied to ourselves

```
sha256(
    "verdx:composition:v1"      20 B
    roster_hash                 32 B   model ids and versions, in panel order
    prompt_template_hash        32 B
    salt                        32 B
    docket_id                    8 B   u64 LE
    round                        1 B
)
```

`open_round` writes this hash on-chain **before any model has been called**, and `seal_ruling` takes
the preimage and recomputes it for comparison. A mismatch is `CompositionMismatch`.

**Effect**: running an adjudication, reading the result, and then picking a favorable panel
composition stops being a policy violation and becomes **a failed hash check**. The revealed
`roster_hash` and `prompt_template_hash` are recorded permanently in the `Ruling`.

---

## 7. Decision rules -- no arbitrary tie-break

### 7-1. Aggregation key

Votes are bucketed by **outcome value**, where outcome value = `(kind, claimant_bps)`.
`Split:4000` and `Split:6000` are **different results**. The reason is not part of the aggregation
key -- this is the same definition, character for character, that the off-chain verdict formatter
uses.

### 7-2. Decision

```
quorum             = panel_size / 2 + 1         (majority of the seated panel)
majority_threshold = revealed / 2 + 1           (majority of those who showed up)
converged          = (the top bucket is unique) AND (top_votes >= majority_threshold)
consensus_bps      = top_votes * 10000 / revealed     (floor)
dissent_count      = revealed - top_votes
```

- If `revealed < quorum` the case cannot be sealed at all (`QuorumNotMet`).
- **If `converged == false` the result is `Unadjudicable` + `AmbiguousStandard` + `no_majority = true`.**
  A tie and a plurality short of a majority both land here.
  **There is no tie-break on lowest docket id, earliest reveal, or claimant-favors-first** -- every
  one of those invents a winner the panel did not produce.
- The `no_majority` flag separates **"the panel agreed it cannot be adjudicated"** from **"the panel
  failed to converge"**. Both carry the label `Unadjudicable`, so without this field the distinction
  disappears.
- When the majority is `Unadjudicable`, the reason is the most-voted reason within it. **On a tie the
  reason is `AmbiguousStandard`** -- not an arbitrary pick, but because a panel that agreed on "cannot
  adjudicate" while splitting on why is precisely the situation where **the criteria did not determine
  a conclusion**.

### 7-3. Verified

`anchor test` scenarios:
- 2:1 majority -> `ForClaimant`, `dissent_count=1`, `consensus_bps=6666`
- 2:1 unadjudicable -> `Unadjudicable` + `InsufficientEvidence`, `no_majority=false`
- 1:1:1 three-way -> `Unadjudicable` + `AmbiguousStandard`, `no_majority=true`, `consensus_bps=3333`
- mutation forcing `converged = true` -> the three-way case manufactures a winner and is caught as a
  **test failure**

---

## 8. Minority preservation

The `JurorOpinion` account is **created at commit time and never closed**. It keeps its own
`outcome`, `reason`, `rationale_hash` and `model_fingerprint` exactly as revealed.

- `mark_dissent` sets `is_dissent` after sealing, with **the program computing it itself**. No caller
  asserts who was in the minority.
- `dissent_marked` separates **"not a dissenter"** from **"not examined yet"**. Collapsing both into
  `false` would erase the distinction.
- In a `no_majority` case **everyone outside the top bucket is a dissenter**. There is no majority, so
  there is nothing to belong to.
- **Returning a bond does not empty the account.** `debit_pda` always leaves the rent-exempt minimum
  behind -- scraping to zero lets the runtime delete the account, and that would erase the minority
  opinion the archive exists to preserve.
- `Juror.dissents` counts **dissents per model**. If one model monopolizes the minority side, that
  model is not more sensitive; it is aligned differently, and that is a signal to recompose the panel.
  A total alone does not show it.
- A separate `DissentRecorded` event is emitted, so an indexer that follows logs rather than scanning
  accounts still receives every minority position without having to go looking for it.

---

## 9. Sealing is irreversible

- **The program contains no instruction that modifies the verdict fields of a `Ruling`.** There is no
  `amend_ruling`.
- `Ruling` is `init`, so sealing the same round twice makes the runtime abort with `already in use`.
  A hard failure, not a quiet overwrite.
- `evidence_hash` and `criteria_hash` are written once by `file_docket` and have no rewrite path.
  **No code path exists that swaps the evidence afterwards.**
- At seal time the `Ruling` **copies the evidence and criteria hashes into itself**. A reader holding
  only that one account can still check what the ruling was based on.
- The only correction path is **appeal**. An appeal round produces a new `Ruling`, and the original
  stays where it is, beside it. Details: `docs/appeal-spec.md`.

Verified: negative test `[negative] refuses to seal the same round twice` -> `already in use`.

---

## 10. Bonds, rewards, slashing

### 10-1. Parameters

| Constant | Value | Rationale |
|---|---|---|
| `MIN_PANEL_SIZE` | 3 | A one-member panel cannot have a minority |
| `MAX_PANEL_SIZE` | 9 | The bound on every on-chain `Vec`, and the bound on seal transaction cost |
| `MAX_APPEAL_ROUNDS` | 2 | Unlimited retrials let the deeper pocket keep going until the panel tips |
| `APPEAL_DEPOSIT_MULTIPLIER` | 2 | The deposit doubles each round |
| `MIN_PHASE_WINDOW` | 5 s | **A floor against a degenerate zero-length window, not a recommended value** |
| `MAX_PHASE_WINDOW` | 7 d | Stops a case from staying open forever with a deposit locked inside |
| `REWARD_CLAIM_WINDOW` | 30 d | After this the remainder is swept to the treasury |
| `MIN_GRACE` / `MAX_GRACE` | 5 s / 30 d | The permitted range for the two policy values below |
| `Bench.filed_withdraw_grace` | **policy value** | How long after filing before a filer may reclaim a case that never opened |
| `Bench.force_close_grace` | **policy value** | How long after the reveal deadline before anyone may force the round closed |
| `SLASH_TIER_BPS` | `[1000, 2500, 5000]` | See below |
| `BPS_DENOMINATOR` | 10000 | There is no floating point on-chain |

### 10-2. Tiered slashing -- why not burn the whole bond

`slash_absent_juror` targets only jurors who **committed and then did not reveal**. Withholding a
reveal is the one way to break a commit-reveal panel: watch the case turn against you, then simply
disappear.

The penalty is tiered by accumulated strikes and **never reaches the full bond at any tier**:

| Strike | Forfeited | Returned |
|---|---|---|
| 1st | 10% | 90% |
| 2nd | 25% | 75% |
| 3rd or later | 50% | 50% |

**Burning the full bond on a first miss punishes an outage exactly as hard as sustained bad faith.**
And a juror who can lose everything from a single miss will file **the safe majority position instead
of an honest dissent**. That would destroy the very thing this program exists to record. That is why
the ceiling is 50%.

The forfeited portion goes to the `treasury`; the remainder is reclaimed by the juror via
`claim_juror_bond`. `Juror.strikes` never decreases.

### 10-3. Rewards -- a dissenter is paid the same

```
reward_pool      = panel.reward_budget * juror_reward_bps / 10000
reward_per_juror = reward_pool / revealed_count
```

`open_round` moves the case's unbudgeted deposit into that round's `reward_budget`. An appeal deposit
therefore funds the appeal panel, and **double payment is structurally impossible**.

**Every juror who revealed receives the same amount. There is no majority/minority distinction.**
Paying only the winners puts a price on honest disagreement, and the panel learns to converge for the
money rather than for the reasons.
Verified: `pays the dissenter exactly what it pays the majority`.

Unclaimed remainder goes to the treasury via `sweep_docket_residue` once `REWARD_CLAIM_WINDOW` has
passed. The unlock is by **deadline, not by claim count** -- one juror who never shows up must not be
able to lock the balance forever.

### 10-4. Escape hatches -- when the operator stops responding

Most of the instructions in section 5 need **bench authority** to move a case forward. So if the
operator simply stops responding, (a) the deposit of a case that was filed but never opened is stuck,
and (b) if a round was opened but neither sealed nor dismissed, `panel.closed` stays false forever and
**every juror's bond is locked**.

This is not theft -- the money goes nowhere. But **"not theft" and "recoverable" are different things,
and a protocol only the absent party can unlock is not finished.**

| instruction | Who | When | Result |
|---|---|---|---|
| `withdraw_docket` | **filer only** | `status == Filed` and `filed_at + filed_withdraw_grace` elapsed | `Dismissed` + deposit returned |
| `force_close_round` | **anyone** | round 0, `reveal_deadline + force_close_grace` elapsed | panel closed + `Dismissed` + returned to filer |
| `force_close_appeal_round` | **anyone** | round >= 1, same | panel closed + **original ruling stands** + returned to appellant + `DismissedUnheard` |

**Four design rules:**

1. **`force_close_*` deliberately does not carry `has_one = authority`.** Adding it would reintroduce
   exactly the dependency being removed. There is a `closer: Signer`, but any signer will do; it exists
   to record who unlocked the case in the event and to pay the fee, not to authorize anything.
2. **A round that reached quorum can still be force-closed.** A round that could have been sealed and
   was left sitting is precisely why this instruction exists. `RoundForceClosed.was_sealable` records
   the difference between "could not" and "did not".
3. **It does not seal on the operator's behalf.** Sealing requires the panel composition preimage,
   which only the operator holds. So **no ruling is invented that does not exist**. A force-closed
   round produces no `Ruling` account.
4. **`withdraw_docket` shuts the moment a round opens.** From that point jurors have posted bonds, so
   the filer cannot pull the case out from under them.

**An asymmetry we do not hide**: jurors in a force-closed round **get their bond back but receive no
reward.** The reward share lives in the `Ruling`, and there is no ruling. In other words, **the cost of
an abandoned round is borne by the jurors.** That is why the grace period must not be set short.

---

## 11. Arithmetic discipline

- There are **zero** raw `+ - *` operations on money and counters. Every one is `checked_*` plus
  `ok_or(BenchError::MathOverflow)`, or an intentional `saturating_*`. (Gate measurement: 173
  money/counter lines, 0 raw arithmetic, 35 `checked_*` sites, 8 `saturating_*` sites, 34
  `MathOverflow` sites.)
- `Cargo.toml` sets `[profile.release] overflow-checks = true`, so even if a raw operation survived it
  would panic rather than wrap.
- PDA balance movement is funneled through a single `debit_pda`, which **always leaves the rent-exempt
  minimum behind**.
- All 45 error variants are named through `#[error_code]`. An explorer shows a name, not `Custom(n)`.

---

## 12. Out of scope

**Two lines that must be shown verbatim, in English, on the web:**

> `we cannot eliminate correlated error across models`
> `we cannot fully prevent adversarial evidence crafting`

What this program **does not guarantee**:

1. **Independence between models.** All the program can enforce is **mutual concealment
   (commit-reveal) and separate execution**. When models produce correlated errors there is no
   on-chain device that stops it. That is why the panel is always described as
   `independently prompted, separately operated models`, and never with a bare claim that the models
   are independent of one another.
2. **Bit-identical reproduction.** Commercial inference APIs cannot deliver it. What this design
   offers is an **`auditable`** record, and **`re-examination`** rather than replay.
3. **The evidentiary weight of a model fingerprint.** `model_fingerprint` is a **statistical
   attribution record, not a cryptographic proof of origin**. Any surface that quotes this field
   carries that wording with it.
4. **Adversarial evidence.** Evidence is submitted by the disputing parties themselves, which means an
   attacker holds write access to the model input. All the chain does is commit a hash at submission
   time to **block later substitution**; it does not stop indirect prompt injection.
5. **The correctness of the verdict.** This program records what the panel said. It does not prove
   that what the panel said is right.

**Banned phrasing**: nothing here claims the panel cannot err, that a ruling is beyond question, or
that its judgment is flawless. A gate scans this repository for those three claims.
(Gate measurement: `scanned=14 hits=0 verdict=PASS`.)

---

## 13. Fields the honesty metrics read

| Metric | Numerator | Denominator | On-chain basis |
|---|---|---|---|
| `dissent_rate` | `total_dissenting_cases` | `total_sealed` | Per case. Re-sealing on appeal does not increment `total_sealed` |
| `minority_rate` | `total_dissenting_opinions` | `total_opinions` | **Per vote. It measures something different from the row above** |
| `appeal_rate` | cases where an appeal was filed | `total_sealed` | |
| `reversal_rate` | `total_appeals_reversed` | `total_appeals_heard` | **"heard", not "filed"** |

- Per-case counters increment **only on a round 0 seal**. An appeal that seals the same case again is
  not counted as a second case.
- Per-vote counters increment **in every round**, because appeal rounds produce real opinions too.
- Do not merge the two into one metric. Looking only at the per-case number hides the asymmetry
  between `2:1` and `1:2`.
- **Do not present a low dissent rate as an achievement.** The UI must carry the interpretation next to
  it: "a low dissent rate may be a signal that the panel is not independent."

---

## 14. Related documents

- `docs/appeal-spec.md` -- the appeal procedure in detail
- `docs/security.md` -- what is verified and what is not guaranteed
- `programs/verdx-bench/src/` -- the program source
- `idl/verdx_bench.json` -- the machine-readable canonical interface
- `tests/` -- the `anchor test` suite referenced throughout this document
