# VERDX Security: what is guaranteed and what is not

> Scope: the `verdx_bench` Anchor program in this repository.
> **The rule this document follows: every guarantee states how it is enforced and how it was verified.**
> Any item that cannot carry verification evidence does not go into section 2 -- it is demoted to
> section 5 (trust assumptions) or section 6 (open issues).
> **Section 3 must be read with the same weight as section 2.** Writing the non-guarantees small is
> itself a form of overstatement.
>
> Last updated: 2026-08-20 / not deployed (it is not live on any cluster) / 21 instructions

---

## 1. Threat model

| Actor | What we assume they can do |
|---|---|
| **Dispute parties** | Author and submit evidence themselves. They can craft it adversarially. They can file arbitrary cases without limit (the only cost is the bond) |
| **Juror (model operating key)** | Choose its opinion freely. Commit and then never reveal. Attempt to collude with other jurors |
| **Operator (bench authority)** | Open and close rounds, choose the panel composition, decide when to seal. **Section 5 states the exact boundary of this power** |
| **Third party** | Call any instruction. Three permissionless instructions are in fact open to everyone |
| **Build environment** | Actually compromised in this case. See section 7 |

**What we do not assume**: that a model takes a bribe -- a model is not a decision-making agent that
receives a payoff. The collusion, vote-buying and p+epsilon attacks that actually broke Kleros and UMA
do not apply to this structure. In exchange, two different problems appear: **operator trust** and
**model correlation**. Sections 3 and 5 are about those.

---

## 2. Verified guarantees

Each item: **what / what enforces it / how it was verified.**

### 2-1. A juror's opinion is fixed before the commit and cannot be changed afterwards

- **Enforcement**: `reveal_opinion` makes **the program recompute** `sha256` over the revealed values
  and compare it against `opinion.commitment`. A mismatch is `CommitmentMismatch`.
  The verdict label, `claimant_bps`, **the reason a case is unadjudicable**, the rationale hash,
  the model fingerprint and the salt are all part of the preimage.
- **Verification**: `[negative] refuses a reveal whose values do not match the commitment` --
  the same juror with the same salt revealing only a different label is rejected, and **an honest
  reveal immediately afterwards passes** (control).
- **Mutation check**: removing this comparison made that test fail with
  `expected "CommitmentMismatch" but the transaction succeeded`. **The check is real.**

### 2-2. A commit cannot be replayed into another case or another round

- **Enforcement**: the preimage carries the domain tag `"verdx:opinion:v1"` plus `docket_id` (8B LE)
  and `round` (1B). Operator commitments use a separate tag, `"verdx:composition:v1"`.
- **Why**: without domain separation, a round 0 commit could be replayed into an appeal round, which
  would pin a position before the appeal panel even exists. Because the two tags differ, one
  preimage also cannot be passed off as the other.
- **Verification**: domain separation is exercised because the TS test helpers hold a **second
  implementation independent of the Rust one**; all 26 tests pass only if both sides produce the same
  hash. Change one side and it breaks immediately.

### 2-3. Reveals open only after the commit phase has closed

- **Enforcement**: reveals are allowed only when `now > commit_deadline` **or** every seat is filled
  (`CommitWindowOpen`). Once seats are full no further commit is possible, so opening early leaks
  nothing.
- **Why**: without it, a late juror could read the votes already revealed and commit the same
  position, which turns the commit scheme into decoration.
- **Verification**: this rule **exposed a defect in the tests themselves.** On the first run the
  forged-reveal test failed with `CommitWindowOpen` rather than `CommitmentMismatch` -- it tried to
  reveal without filling the panel and hit the phase check first. It was caught only because the
  helper **compares the error code as well.** Had the test merely asserted "it throws", it would
  have gone green without ever exercising commitment verification.

### 2-4. The operator cannot see the result and then pick the panel

- **Enforcement**: `open_round` writes
  `sha256(roster_hash || prompt_template_hash || salt || docket_id || round)` on chain
  **before any model is called**. `seal_ruling` takes the preimage, recomputes and compares, and a
  mismatch is `CompositionMismatch`. The revealed values are recorded permanently in `Ruling`.
- **Why**: this is commit-reveal applied **to the operator itself**, not to the panel. Running the
  adjudication and then picking a favourable composition stops being a policy violation and becomes
  a hash check failure.
- **Verification**: `[negative] refuses a seal whose panel composition does not match the
  pre-commitment` -- an attempt to seal with a different roster after seeing the result is rejected,
  and **sealing with the committed roster succeeds** (control).
- **Mutation check**: removing the comparison made it fail with
  `expected "CompositionMismatch" but the transaction succeeded`.

### 2-5. A sealed ruling has no edit path at all

- **Enforcement**: (a) there is **no instruction in the program** that writes the verdict fields of
  `Ruling` -- there is no `amend_ruling`. (b) `Ruling` is `init`, so re-sealing the same round is
  killed by the runtime with `already in use`. (c) `evidence_hash` and `criteria_hash` are written
  once in `file_docket` and have no rewrite path.
- **Why**: this is **the absence of a code path**, not a discipline. That is stronger than a rule
  saying "do not edit this".
- **Verification**: `[negative] refuses to seal the same round twice` -> `already in use`.
- The only correction mechanism is appeal, and an appeal creates a new `Ruling` while the original
  stays beside it (verified: after a reversal the original still reads as
  `ForClaimant / round=0 / panel_size=3`).

### 2-6. The runtime cannot erase a dissent

- **Enforcement**: a `JurorOpinion` account is created at commit time and **is never closed**.
  Bond returns and slashes both go through `debit_pda`, and that function **always leaves the
  rent-exempt minimum** (`RentReserveViolation`). Draining an account to zero would let the runtime
  delete it, and that would delete a dissent the archive is supposed to keep forever.
- **Verification**: `returns what the slash left, without deleting the opinion` -- after the bond is
  recovered, `getAccountInfo` is confirmed to be **non-null**.
- Side note: `is_dissent` is **computed by the program itself** in `mark_dissent`. The caller does
  not assert who was in the minority. `dissent_marked` distinguishes "not a dissent" from
  "not examined yet".

### 2-7. No winner is invented on a tie or a sub-majority

- **Enforcement**: `converged = (single largest bucket) AND (top_votes >= revealed/2 + 1)`.
  If that is false, the outcome is `Unadjudicable` plus `AmbiguousStandard` plus `no_majority = true`.
  Tie-breaks such as lowest id, earliest reveal or claimant-favoured are **not in the code.**
- **Verification**: `seals a three-way split as Unadjudicable rather than inventing a winner` --
  a 1:1:1 case yields `Unadjudicable` / `noMajority=true` / `consensusBps=3333`, and **all three
  positions remain readable as submitted** (including the bps of `Split:4000`).
- **Mutation check**: forcing `converged = true` made this test fail.

### 2-8. No unchecked arithmetic on money or counters

- **Enforcement**: `checked_*` with `ok_or(MathOverflow)`, or deliberate `saturating_*`.
  In addition, `[profile.release] overflow-checks = true` -- if a raw operation survives anywhere,
  it panics rather than wrapping.
- **Verification (with controls)**: `positive_control=1 / negative_control=0 /
  scanned_files=4 / money_or_counter_lines=190 / raw_arithmetic_on_those_lines=0 / verdict=PASS`.
  41 sites use `checked_*`, 8 use `saturating_*`, 40 carry `MathOverflow`.
  All raw arithmetic in the program -- **16 lines / 22 matches** -- was **classified by hand** (one
  line can produce several matches, which is why the two numbers differ): 2 are false positives from
  `*votes` dereferences, and the rest are either compile-time constants
  (`8 + INIT_SPACE`, `30 * 24 * 60 * 60`) or `u8 <= 9` boundary values (`panel_size / 2 + 1`).
  **Zero on the money path.**

### 2-9. Authorization checks are explicit on every instruction

- Operator only, 8 instructions: `has_one = authority` (`update_bench_revision`, `enroll_juror`,
  `set_juror_active`, `open_round`, `seal_ruling`, `dismiss_docket`, `dismiss_appeal_unheard`,
  `sweep_docket_residue`)
- Juror only, 3 instructions: signature plus the `opinion.juror == juror.key()` constraint
- Fund recipients are pinned: `has_one = filer` / `has_one = appellant` /
  `bench.treasury == treasury.key()`
- Permissionless, 3 instructions (`mark_dissent`, `resolve_appeal`, `slash_absent_juror`):
  **the caller has nothing to assert.** The program computes the result from on-chain state alone.
  Gating a computation that returns the same answer no matter who calls it only creates a
  censorship point
- **Verification**: `[negative] refuses a seal from anyone but the bench authority` ->
  `ConstraintHasOne`, followed immediately by a successful seal from the real authority (control).
  `[negative] refuses to slash a juror who did reveal` -> `NotAbsent`.
  `[negative] refuses to slash the same absence twice` -> `BondAlreadySettled`.

### 2-10. Funds are not locked when the operator stops responding

- **Enforcement**: two permissionless escape hatches.
  `withdraw_docket` (filer only, `status == Filed` plus `filed_withdraw_grace` elapsed) returns the
  deposit on a case that was never opened, and `force_close_round` / `force_close_appeal_round`
  (**anyone**, `reveal_deadline + force_close_grace` elapsed) close an abandoned round and set
  `panel.closed` -- which is what makes `claim_juror_bond` work.
- **Why permissionless**: requiring the authority would **reintroduce exactly the dependency we are
  trying to remove.** `closer: Signer` exists so the event records who unblocked it and so someone
  pays the fee -- it is not an authorization.
- **A round that did reach quorum is closable too**: a round that could have been sealed and was
  abandoned is the whole reason this instruction exists. But it **does not seal on the operator's
  behalf** -- only the operator holds the composition preimage. We do not fabricate a ruling that
  does not exist.
- **Verification**: `force-closes an abandoned round so juror bonds move again` -- before the forced
  close, claiming a bond is blocked with `RoundStillOpen`; after it, the claim succeeds, confirmed by
  balance comparison. **The wallet that executed the close was neither the authority, nor the filer,
  nor a juror.**
  `force-closes an abandoned appeal round, leaving the prior ruling in force` -- confirmed that the
  original ruling stays in force, `sealed_round` is unchanged, **the `Ruling` account for that round
  is null** (no ruling was created), and `total_appeals_heard` is unchanged.
- **Mutation check**: removing the grace check and the `status == Filed` check each made the
  corresponding negative tests fail, three in total.

**An asymmetry we are not hiding**: jurors on a force-closed round get their bond back but **get no
reward** (the reward share lives in `Ruling`, and there is no ruling). The cost of an abandoned round
falls on the jurors. That is why the grace period must be set generously, and it should be read
together with the operator-power item in section 5.

---

## 3. What is not guaranteed -- this carries the same weight as section 2

### 3-1. Correlated error across models cannot be eliminated

> `we cannot eliminate correlated error across models`

What the program can enforce is **mutual secrecy (commit-reveal) and separate execution**, and
nothing more. That stops jurors from **seeing** each other; it does not stop them from **being wrong
in the same way.**

Measured basis: 9 frontier LLMs drawn from 7 model families amounted to roughly **two effectively
independent votes**, meaning **three quarters of the nominal independence was lost.**
This is why the copy must say
**`independently prompted, separately operated models`**, never `independent models`.

**One corollary**: a low dissent rate is not an achievement. It may instead be **a signal that the
panel is not independent.** The interface has to publish that reading alongside the number.

### 3-2. Adversarial evidence crafting cannot be fully prevented

> `we cannot fully prevent adversarial evidence crafting`

**Evidence is submitted by the disputing parties themselves. That means an attacker holds write
access to the model input.** This is a point where we are **worse** than Kleros or UMA.

The chain does exactly one thing about it: the `evidence_hash` committed at submission time
**blocks after-the-fact substitution.** Indirect prompt injection itself cannot be stopped on chain,
and every mitigation -- structured envelopes, physical separation of instructions from data,
recording injection-detection results in the ruling, multiple independent sources -- belongs to the
off-chain `bench-runtime`.

### 3-3. Not reproducible -- it is `auditable`, not `reproducible`

`temperature=0` only fixes the token selection rule. **The dynamic batch size of an inference server
changes the reduction tree and therefore changes the logits themselves.** Bit-identical reproduction
requires controlling your own inference infrastructure and is not achievable through commercial API
calls.

What we provide is **re-examination, not reproduction** -- the evidence hash, the prompt hash, the
model composition, the ruling hash and the dissents are all on chain, so **anyone can resubmit the
same input and compare the outcome.**

**Do not write `reproducible` or `deterministic` about model output.**

### 3-4. A model fingerprint is not proof of origin

`model_fingerprint` is a **statistical attribution record, not a cryptographic proof of origin.**
That exact phrase is stated in the interface tooltip. The program only commits those 32 bytes; it
does not verify that they came from any particular model -- **a juror key can put an arbitrary value
there.** The value of the fingerprint is that roster drift can be audited after the fact, not that
anything is authenticated.

### 3-5. The correctness of a verdict

This program records **what the panel said**; it does not prove that what they said is **right.**
`infallible`, `absolute truth` and `perfect judgment` are banned words
(gate measurement: `scanned=14 hits=0 verdict=PASS`).

---

## 4. Attack-by-attack summary

| Attack | Result | Basis |
|---|---|---|
| Change the verdict at reveal time | **Blocked** | 2-1 |
| Swap only the stated reason | **Blocked** (the reason is in the preimage) | 2-1 |
| Replay a commit into another round | **Blocked** | 2-2 |
| Commit late after reading revealed votes | **Blocked** | 2-3 |
| Swap the panel after seeing the result | **Blocked** | 2-4 |
| Edit a sealed ruling | **Blocked** (no code path) | 2-5 |
| Double-seal the same round | **Blocked** | 2-5 |
| Substitute evidence after the fact | **Blocked** (no rewrite path) | 2-5 |
| Delete a dissent | **Blocked** (rent floor) | 2-6 |
| Invent a winner on a tie | **Blocked** | 2-7 |
| Tamper with someone else's opinion account | **Blocked** (`ForeignOpinionAccount`) | 2-9 |
| Seal as a non-authority | **Blocked** (`ConstraintHasOne`) | 2-9 |
| Point the treasury at my own wallet | **Blocked** (`TreasuryMismatch`) | 2-9 |
| Redirect a refund to my own wallet | **Blocked** (`has_one = filer/appellant`) | 2-9 |
| Destabilize a round by never revealing | **Mitigated** (tiered slashing) | `verdict-spec.md` 10-2 |
| Grind the system with endless appeals | **Mitigated** (doubling deposit, cap of 2) | `appeal-spec.md` 3, 8 |
| **Adversarial evidence injection** | **Not blocked** | 3-2 |
| **Inducing model correlation** | **Not blocked** | 3-1 |
| **Operator censorship / stalling** | **Not blocked** | Section 5 |
| **Submitting a fake model fingerprint** | **Not blocked** | 3-4 |

---

## 5. Trust assumption -- the bench authority

**Stated plainly: this program is not trustless with respect to the operator.**

What the operator **cannot** do (the program prevents it):

- Edit a sealed ruling, or change the evidence or criteria hashes
- Forge a juror opinion (a juror signature is required)
- **Change the panel composition after committing to it** (2-4)
- Confiscate beyond the slash tier (`SLASH_TIER_BPS` caps at 50%)
- Reclaim case escrow before the claim deadline (`REWARD_CLAIM_WINDOW`)
- Move funds to any address other than the treasury

What the operator **can** do (the program does not prevent it):

1. **Choose the panel composition.** The pre-commitment only prevents "choosing after seeing the
   result". **It does not prevent choosing a biased roster before seeing anything.**
   The mitigation is a permanently published `BenchRevision` plus per-model tendency statistics --
   that is disclosure, not cryptography.
2. **Not opening a round, or not sealing (liveness).** The operator **can decline to move a case
   forward** -- that is still not prevented. What is prevented is **funds being locked: the escape
   hatches in 2-10 release them once the grace period passes.** In other words the operator can kill
   a case but **cannot hold the money hostage.** The price is unpaid juror work, and that is written
   down in 2-10 as well.
3. **Control juror enrollment** (`enroll_juror` / `set_juror_active`).
4. **Front-run `initialize_bench`.** It is a singleton PDA, so immediately after deployment anyone
   can initialize it first. Initialization must happen in the same session as the deploy
   transaction. **This is a deployment runbook item.**

---

## 6. Known open issues

| Item | Detail | Status |
|---|---|---|
| ~~Seal liveness~~ | ~~If the operator neither seals nor dismisses, juror bonds stay locked forever~~ | **Resolved** -- `force_close_round` / `force_close_appeal_round` (2-10) |
| ~~Filing liveness~~ | ~~If no round is opened from `Filed`, there is no return path for the filing bond~~ | **Resolved** -- `withdraw_docket` (2-10) |
| Juror reward on abandoned rounds | A force-closed round has no `Ruling`, so the reward share is undefined. Jurors go unpaid | **Intentional trade-off**, stated in 2-10 |
| `AppealOutcome::Withdrawn` | The enum value exists but no instruction sets it | **Unimplemented** (noted in `appeal-spec.md` section 10) |
| Model fingerprint authenticity | A juror key can supply an arbitrary value | 3-4. Structural limitation |
| External audit | Never had one | **Not performed** |
| Deployment | Not live on any cluster | Not deployed |

**Do not state this table in the present tense in marketing copy.**

---

## 7. Supply chain -- actually compromised in this case

On 2026-08-20 a build of this program failed while **executing a malicious crate**. This is a
measurement, not a hypothesis.

- `arrayref v0.3.10` (transitively: `anchor-lang -> solana-program -> blake3 -> arrayref`) declared a
  dependency on `proc-macro1 v1.0.107`. `proc-macro1` is a typosquat of `proc-macro2`, and its
  `authors` field was forged to impersonate the maintainer of `proc-macro2`.
- Its `build.rs` fetches a payload from a URL assembled out of base64 fragments **with TLS
  certificate verification disabled** (an `AcceptAll` verifier), writes it to `/tmp/rust-setup` and
  runs it detached. The Windows variant uses `.vbs` and `wscript` to escape the cargo job object.
- **The dropper succeeded.** A 4.16MB ELF payload (`sha256 408ef220...ba434`) executed on the build
  host and persisted itself as a user-level service. The payload is **not** a copy of the build
  script; it is a separate implant that bundles cryptographic crates such as AES-GCM.
- Both versions were **removed** from crates.io after publication.

**Lessons applied to this project**:

1. **Do not write a build failure off as "an environment problem."** This one looked like a network
   timeout, and it genuinely was a timeout -- but looking at **who was trying to fetch what** turned
   it into a dropper.
2. **A build script that touches the network is itself an anomaly signal.** A registry sweep found
   that **0 out of 57** healthy crates use the network
   (`positive_control=FIRED / negative_control=SILENT`).
3. **Full lockfile sweeps are now standing practice.** A sweep tool sits next to the program in
   `scripts/` and runs on three axes: one-character-apart pairs inside our own lockfile, similarity
   against well-known crates, and existence lookups against crates.io.
   Current result: `registry_crates=221 / missing=0 / yanked=0 / network_errors=0 / verdict=PASS`.

---

## 8. Verification evidence summary

```
anchor build         exit 0   .so 617,648 B   IDL instructions 21 / accounts 8 / events 13 / errors 45
anchor test          26 passing / 0 failing / exit 0   (localnet, own validator)

mutation controls 1  3 violations injected -> 18 passing / 3 failing.  only the 3 matching tests
                     failed, 0 collateral damage
                     M1 remove the commit hash comparison   -> 2-1 test fails
                     M2 remove the composition pre-commit check -> 2-4 test fails
                     M3 force majority to always converge   -> 2-7 test fails
mutation controls 2  3 violations injected -> 23 passing / 3 failing.  only the 3 matching tests
                     failed, 0 collateral damage
                     M4 remove the withdraw grace check        -> 2-10 test fails
                     M5 remove the withdraw status==Filed check -> 2-10 test fails
                     M6 remove the force_close grace check      -> 2-10 test fails
                     after both rounds, restored sources were byte-identical under cmp
                     and 26 passing was reconfirmed

overstatement gate   scanned=14 hits=0 verdict=PASS
money arithmetic     positive_control=1 negative_control=0
                     scanned_files=4 money_lines=190 raw=0 verdict=PASS
mermaid parser check control_valid=ACCEPTED control_broken=REJECTED
                     scanned_blocks=2 failed=0 verdict=PASS   (mermaid 11.4.1 + jsdom)
build.rs dropper     positive_control=FIRED(6) negative_control=SILENT scanned=57 hits=0 PASS
dependency existence scanned=221 missing=0 yanked=0 network_errors=0 PASS
```

**"Everything passes" was never used as the evidence.** We confirmed that each mutation breaks
exactly the test it should and nothing else, and every gate was run against positive and negative
controls before it was trusted. Those controls actually caught three things: the test defect in 2-3,
**a second instance of the same trap** (the appeal force-close test committed only 3 jurors on a
5-seat panel and died with `CommitWindowOpen`), and the false `0` the arithmetic gate produced on its
first run (three causes at once: an ERE bracket terminating early, an inline ugrep versus GNU grep in
a script file, and a misplaced control block).

---

## 9. Related documents

- `docs/verdict-spec.md` -- vocabulary / state machine / commit-reveal preimage / PDAs / 21 instructions
- `docs/appeal-spec.md` -- appeal procedure / denominator discipline
- `programs/verdx-bench/src/` -- the program source that every guarantee above points at
- `idl/verdx_bench.json` -- the generated IDL (21 instructions / 8 accounts / 13 events / 45 errors)
- `tests/` -- the 26 tests, including every negative test and control cited above
