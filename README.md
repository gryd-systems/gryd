# verdx-bench

**An on-chain bench for disputes that are decided by models and recorded whether or not the panel agreed.**

`verdx-bench` is the Solana program behind VERDX. It files disputes, seats a panel of independently
prompted, separately operated models, collects their opinions under commit-reveal, seals one ruling
per round, and keeps every minority opinion on chain next to the majority it lost to.

It is an arbitration tool that two parties agree to use. It is not a court, it does not give legal
advice, and nothing in it claims that a ruling is correct.

<a href="https://github.com/VerdxResearch/verdx-bench/blob/main/LICENSE"><img src="https://img.shields.io/github/license/VerdxResearch/verdx-bench?style=flat-square&color=5A5C63&labelColor=0C0D10" alt="license"></a>
<a href="https://www.anchor-lang.com/docs"><img src="https://img.shields.io/badge/anchor-0.31.1-B3261E?style=flat-square&labelColor=0C0D10" alt="anchor 0.31.1"></a>
<a href="https://solana.com"><img src="https://img.shields.io/badge/solana--cli-3.0.0-5A5C63?style=flat-square&labelColor=0C0D10" alt="solana-cli 3.0.0"></a>
<a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/rustc-1.95.0-5A5C63?style=flat-square&labelColor=0C0D10" alt="rustc 1.95.0"></a>
<a href="https://github.com/VerdxResearch/verdx-bench/blob/main/idl/verdx_bench.json"><img src="https://img.shields.io/badge/instructions-21-EDEDEF?style=flat-square&labelColor=0C0D10" alt="21 instructions"></a>
<a href="https://github.com/VerdxResearch/verdx-bench/blob/main/tests/verdx-bench.ts"><img src="https://img.shields.io/badge/tests-26%20cases-EDEDEF?style=flat-square&labelColor=0C0D10" alt="26 test cases"></a>
<a href="https://github.com/VerdxResearch/verdx-bench/blob/main/toolchain.json"><img src="https://img.shields.io/badge/program-not%20deployed-B98A3C?style=flat-square&labelColor=0C0D10" alt="not deployed to any cluster"></a>
<a href="https://verdx.dev"><img src="https://img.shields.io/badge/site-verdx.dev-B3261E?style=flat-square&labelColor=0C0D10" alt="verdx.dev"></a>
<a href="https://github.com/VerdxResearch/verdx-sdk"><img src="https://img.shields.io/badge/sibling-verdx--sdk-5A5C63?style=flat-square&labelColor=0C0D10" alt="verdx-sdk"></a>
<a href="https://github.com/VerdxResearch/verdx-cli"><img src="https://img.shields.io/badge/sibling-verdx--cli-5A5C63?style=flat-square&labelColor=0C0D10" alt="verdx-cli"></a>
<a href="https://github.com/VerdxResearch/verdx-bench/issues"><img src="https://img.shields.io/github/issues/VerdxResearch/verdx-bench?style=flat-square&color=5A5C63&labelColor=0C0D10" alt="issues"></a>
<a href="https://github.com/VerdxResearch/verdx-bench"><img src="https://img.shields.io/github/stars/VerdxResearch/verdx-bench?style=flat-square&color=5A5C63&labelColor=0C0D10" alt="stars"></a>

```
program id  Y52J7kJcqph4PxWyru5W4eqb9pJw8FdMHxsWVM3xhLW
cluster     none -- this program has not been deployed to devnet or mainnet
surface     21 instructions / 8 accounts / 13 events / 45 named errors
```

The program id above is the workspace key the program is built against. Nothing here is live, and
this README will not name a cluster until `toolchain.json` says one.

---

## Why this exists

Existing dispute layers are slow, and their cost floor rules out the disputes that are most common.

| | Kleros (Curation Court) | UMA | verdx-bench |
|---|---|---|---|
| Evidence period | 1 day 15 hours | -- | seconds to minutes |
| Voting period | 3 days 9 hours | 2 hour challenge window, days at the DVM | one commit window, one reveal window |
| Appeal period | 2 days 6 hours | -- | one further round, capped at 2 |
| Cost floor | arbitration fee prepaid by both sides | bond plus gas | inference cost plus Solana fees |
| Cases on record | 508 in the Curation Court over eight years | -- | 0 -- this program has never been deployed |

Two of those columns are the point. The panel runs in parallel, so time to seal is a structural
property rather than a claim. And the last row is deliberately honest: a case count of zero is what
this repository actually has, and a fabricated number would be the fastest way to lose the argument.

There is also a class of attack that does not apply here. Bribery, collusion and p+epsilon attacks
all assume a decision maker who can be paid. UMA has been attacked exactly that way -- one holder
took roughly a quarter of a settlement round through three accounts. A model does not take a bribe.
That removes a failure mode; it does not make the panel right.

---

## What the program does

A dispute enters as a `Docket`. The operator opens a `Panel` for it, publishing the commit and
reveal deadlines and its own pre-commitment to the panel composition. Seated jurors publish opaque
commitments, then reveal against them. When the reveal phase closes, a `Ruling` is sealed and the
panel composition is checked against the pre-commitment that was fixed before any model ran.

```mermaid
%%{init: {'theme':'base','themeVariables':{'background':'#050506','primaryColor':'#16171A','primaryTextColor':'#EDEDEF','primaryBorderColor':'#2A2C31','lineColor':'#5A5C63','secondaryColor':'#0C0D10','tertiaryColor':'#0C0D10','mainBkg':'#16171A','nodeBorder':'#2A2C31','clusterBkg':'#0C0D10','clusterBorder':'#2A2C31','titleColor':'#EDEDEF','edgeLabelBackground':'#050506','textColor':'#EDEDEF','fontFamily':'Spectral, Geist, ui-serif'}}}%%
stateDiagram-v2
    direction LR
    [*] --> Filed: file_docket
    Filed --> UnderReview: open_round
    Filed --> Dismissed: withdraw_docket
    UnderReview --> Sealed: seal_ruling
    UnderReview --> Dismissed: dismiss_docket
    UnderReview --> Dismissed: force_close_round
    UnderReview --> Sealed: dismiss_appeal_unheard
    UnderReview --> Sealed: force_close_appeal_round
    Sealed --> Appealed: file_appeal
    Appealed --> UnderReview: open_round
    Dismissed --> [*]

    note right of Sealed
        One Ruling per (docket, round).
        No instruction rewrites one.
    end note
    note right of Dismissed
        Quorum was never reached.
        A dismissal is not a verdict.
    end note

    classDef seal fill:#16171A,stroke:#B3261E,stroke-width:2px,color:#EDEDEF
    class Sealed seal
```

Two things in that diagram carry the design. Exactly one arrow leaves `Sealed`, and it goes to
`Appealed` -- there is no other door through which a ruling changes. And `Dismissed` is a separate
terminal state from `Sealed`, because a case nobody could rule on and a case ruled a draw are
different facts, and only the second belongs in a denominator that divides by sealed cases.

---

## Commit-reveal, pointed in both directions

A juror publishes a 32-byte commitment first. The preimage binds the verdict, the rationale hash,
the model fingerprint, a salt and the juror's own key, then pins the whole thing to one docket and
one round -- without that pin a commitment published for round 0 could be replayed verbatim into an
appeal round.

```rust
// programs/verdx-bench/src/lib.rs
pub fn opinion_commitment(
    docket_id: u64,
    round: u8,
    juror: &Pubkey,
    outcome: &Outcome,
    reason: Option<UnadjudicableReason>,
    rationale_hash: &[u8; 32],
    model_fingerprint: &[u8; 32],
    salt: &[u8; 32],
) -> [u8; 32]
```

Reveals only open once the commit phase is over -- either its deadline passed, or every seat is
filled so no further commitment is possible. Without that rule a late juror could read a revealed
vote and commit to the same position, and the scheme would be decorative.

The second commitment is the one that constrains the operator. `open_round` publishes
`composition_commitment` before any model is called, and `seal_ruling` recomputes it from the roster
hash, the prompt template hash and a salt. Running a panel, reading the result and then choosing a
favourable roster does not merely violate a policy -- it fails a hash check and the transaction
reverts with `CompositionMismatch`.

```rust
let expected = composition_commitment(
    panel.docket_id,
    panel.round,
    &roster_hash,
    &prompt_template_hash,
    &composition_salt,
);
require!(expected == panel.composition_commitment, BenchError::CompositionMismatch);
```

Model choice is a procedurally significant decision, not an implementation detail: in a published
run of 99 identical consumer disputes, one model found for the consumer 3 times and another 14, and
a single minor version bump moved 10 cases. That is why the roster is committed in advance, numbered
like a case number by `update_bench_revision`, and never edited in place.

---

## What is preserved, and what cannot be undone

**Minority opinions survive.** `mark_dissent` is permissionless: the program compares a revealed
opinion against the sealed outcome itself, so no caller gets to assert who dissented. The
`JurorOpinion` account is never closed, and no lamport path is allowed to drain it below its
rent-exempt floor -- draining it would let the runtime delete a minority opinion the archive exists
to keep. Every juror who revealed is paid the same amount whether or not their opinion carried the
day, because paying only the winning side teaches a panel to converge for money rather than for
reasons.

**Sealing is one-way.** There is no instruction that edits a `Ruling`. A correction is a new round
through the appeal path, which leaves the original standing and readable beside its replacement.

**Non-convergence is a result.** A tie, or a plurality short of a majority, is published as
`Unadjudicable` rather than resolved by a tie-break. Picking the lower docket id, the earliest
reveal, or the claimant's side would each invent a winner the panel never produced.

**Two dissent counters, never merged.** `total_dissenting_cases` divides by sealed cases;
`total_dissenting_opinions` divides by individual opinions. They measure different things, and a low
dissent rate is not a badge -- it can be evidence that the panel members are correlated with one
another.

---

## Liveness: the operator is not load-bearing

Three instructions exist so that an operator who stops answering cannot strand anyone's money.

- `withdraw_docket` -- the filer takes back a docket no panel was ever seated for, after the bench's
  grace period. Once a round opens this path closes for good, because jurors have posted bonds.
- `force_close_round` -- callable by anyone once the reveal deadline plus grace has passed, and
  deliberately callable **even when the round had the votes to seal**. It cannot seal in the
  operator's place: sealing needs the composition preimage, which only the operator holds. No ruling
  is invented.
- `force_close_appeal_round` -- the same for an appeal round, leaving the ruling under appeal in
  force and recording the appeal as `DismissedUnheard` so it stays out of the reversal denominator.

The cost of a force close is real and is stated rather than hidden: jurors get their bonds back but
no reward, because a reward share lives on a `Ruling` and no `Ruling` exists.

---

## The 21 instructions

| # | instruction | Who may call it | What it does |
|---|---|---|---|
| 1 | `initialize_bench` | authority | Creates the singleton bench, its treasury and economic parameters, and the case-number counter |
| 2 | `update_bench_revision` | authority | Mints the next roster revision; revisions are never edited in place |
| 3 | `enroll_juror` | authority | Seats a model on the bench |
| 4 | `set_juror_active` | authority | Takes a model off the active roster or puts it back; the record and its history remain |
| 5 | `file_docket` | anyone | Files a dispute with an evidence hash, a criteria hash and a filing bond |
| 6 | `open_round` | authority | Opens a hearing: windows, panel size, and the composition pre-commitment |
| 7 | `commit_opinion` | a seated juror | Publishes an opaque commitment and posts the juror bond |
| 8 | `reveal_opinion` | the committing juror | Reveals values that must recompute the commitment |
| 9 | `seal_ruling` | authority | Writes the ruling, after checking the composition pre-commitment |
| 10 | `mark_dissent` | anyone | Flags a revealed opinion as a minority position, by comparison with the sealed outcome |
| 11 | `dismiss_docket` | authority | Closes an original hearing that never reached quorum and refunds the filer |
| 12 | `file_appeal` | anyone | Asks for a wider panel, at an escalating deposit, capped at 2 rounds |
| 13 | `resolve_appeal` | anyone | Records `Affirmed`, `Modified` or `Reversed` by comparing both rulings on chain |
| 14 | `dismiss_appeal_unheard` | authority | Closes an appeal round that never reached quorum; the prior ruling stands |
| 15 | `slash_absent_juror` | anyone | Slashes a juror who committed and never revealed, in tiers that never take the whole bond |
| 16 | `claim_juror_bond` | the juror | Returns what the slash left, without deleting the opinion |
| 17 | `claim_juror_reward` | the juror | Pays one equal share of the round's reward pool |
| 18 | `sweep_docket_residue` | authority | Moves the treasury cut and unclaimed rewards out, gated on a claim window |
| 19 | `withdraw_docket` | the filer | Reclaims a docket no panel was ever seated for |
| 20 | `force_close_round` | anyone | Unwinds an abandoned original round without producing a ruling |
| 21 | `force_close_appeal_round` | anyone | Unwinds an abandoned appeal round, leaving the prior ruling in force |

"Anyone" is not "unchecked". For 10, 13 and 15 the program reads on-chain state and computes the
answer itself; there is nothing for a caller to assert, so gating them would only add a censorship
point. Refund recipients are pinned by `has_one` to `docket.filer` and `appeal.appellant`, and any
treasury account must equal `bench.treasury`.

The eight accounts are `Bench`, `BenchRevision`, `Juror`, `Docket`, `Panel`, `JurorOpinion`,
`Ruling` and `Appeal`. Their fields, PDA seeds and space are in
[`docs/verdict-spec.md`](docs/verdict-spec.md).

---

## Build and test

Requires the Solana toolchain and Anchor. The versions this workspace was last built with are in
[`toolchain.json`](toolchain.json), regenerated by `scripts/write-toolchain.sh` rather than typed by
hand.

```bash
git clone https://github.com/VerdxResearch/verdx-bench.git
cd verdx-bench

# anchor build writes target/idl/verdx_bench.json and target/types/verdx_bench.ts
anchor build

# runs a local validator, deploys, and executes the 26 cases in tests/
pnpm install
anchor test
```

`anchor test` starts its own validator, so no cluster configuration is needed. The suite covers the
2:1 seal and the surviving dissent, absence and slashing, `Unadjudicable`, a round that never
reached quorum, a full appeal round, the parameter guards, and both escape hatches.

## Using the IDL

The IDL is committed at [`idl/verdx_bench.json`](idl/verdx_bench.json) so a client can be built
without running this workspace at all.

```typescript
import { Program, AnchorProvider } from "@coral-xyz/anchor";
import idl from "./idl/verdx_bench.json";

const program = new Program(idl as any, AnchorProvider.env());

const [bench] = PublicKey.findProgramAddressSync([Buffer.from("bench")], program.programId);
const [docket] = PublicKey.findProgramAddressSync(
  [Buffer.from("docket"), new BN(caseNumber).toArrayLike(Buffer, "le", 8)],
  program.programId
);

const ruling = await program.account.ruling.fetch(rulingPda);
console.log(ruling.verdictKind, ruling.dissentCount, ruling.consensusBps);
```

`verdx-sdk` and `verdx-cli` wrap this surface; see [Related repositories](#related-repositories).

## Repository layout

```
programs/verdx-bench/src/
  lib.rs        instructions, contexts, commitment hashing, round tally
  state.rs      the eight accounts, the four enums, and the bounds they live in
  errors.rs     45 named errors
  events.rs     13 events
idl/            the built IDL, committed
tests/          26 cases against a local validator
docs/           verdict, appeal and security specifications
scripts/        toolchain.json generator
```

## Out of scope

This section is not a disclaimer bolted on at the end. It is the part of the design that an audit
would otherwise find for us.

**We cannot eliminate correlated error across models.** Nine frontier models drawn from seven
families have been measured at roughly two effectively independent votes -- three quarters of the
nominal independence gone -- and the stronger the models, the more correlated they get. This program
enforces one independence property and one only: while a round is open, a juror learns nothing from
the other jurors, because every commitment is opaque until the reveal phase. That is why the panel
is described as independently prompted, separately operated models and never simply as independent
models. Spreading the roster across model families narrows the problem. It does not close it.

**We cannot fully prevent adversarial evidence crafting.** Evidence is submitted by the parties to
the dispute, which means an adversary holds write access to the panel's input. This is a point where
this design is worse off than a human panel, not better. The mitigations are real but partial:
evidence is rendered as data inside a structured envelope rather than as instructions, its hash is
committed on chain at filing time so it cannot be swapped afterwards, and detected injection
attempts are recorded in the ruling along with the fact that the evidence was down-weighted.

**VERDX rulings are produced by models only; no human review layer is provided.** There is no
instruction in this program through which a person overrides a panel. The appeal path re-hears a
case on a wider panel of models; it does not escalate to a human. A ruling is the output of an
arbitration tool the parties agreed to use. It is not a court decision, it is not legal advice, and
nothing here asserts that it is correct.

**A force-closed round pays no reward.** When the operator abandons a round, `force_close_round`
returns each juror's bond but pays nothing, because a reward share lives on a `Ruling` and no
`Ruling` was ever produced. The cost of that abandonment falls on the jurors who did the work. The
asymmetry is real, it is the reason the grace period is long, and it is documented here instead of
being left for someone to discover on chain.

**Model output is auditable, not reproducible.** `temperature = 0` fixes the token selection rule,
but a hosted inference server's dynamic batch size changes the reduction tree and therefore the
logits, so bit-identical replay through a commercial API is not available. What this program offers
is re-examination: the evidence hash, the criteria hash, the prompt template hash, the roster hash,
the rationale hashes and every minority opinion are on chain, so anyone can put the same inputs back
in and compare what comes out.

**A model fingerprint is a statistical attribution record, not a cryptographic proof of origin.**
The `model_fingerprint` field is committed with the rest of the opinion and is useful for after-the
-fact attribution. It does not prove which model or which version produced a given text.

**What this program is not.** It does not register or vouch for who anyone is. It does not create a
market on outcomes and does not accept or settle wagers. It is not insurance. It does not hold the
disputed asset -- deposits here are filing bonds and juror-reward funding, and the asset under
dispute stays with whichever escrow the integrator is using.

## Specifications

- [`docs/verdict-spec.md`](docs/verdict-spec.md) -- vocabulary, state machine, PDA seeds, the full
  instruction surface, commitment preimages byte by byte, tally rules, arithmetic discipline
- [`docs/appeal-spec.md`](docs/appeal-spec.md) -- deposit escalation, panel widening, outcome
  classification, and why the reversal denominator counts heard appeals only
- [`docs/security.md`](docs/security.md) -- the threat model, ten guarantees that are exercised by
  the test suite, and five things this program does not guarantee

## Related repositories

- [VerdxResearch/verdx-sdk](https://github.com/VerdxResearch/verdx-sdk) -- typed client for this program
- [VerdxResearch/verdx-cli](https://github.com/VerdxResearch/verdx-cli) -- command line access to the same surface
- [verdx.dev](https://verdx.dev) -- project site

## License

MIT. See [LICENSE](LICENSE).
