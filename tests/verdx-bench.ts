import * as anchor from "@coral-xyz/anchor";
import { Program } from "@coral-xyz/anchor";
import { Keypair, LAMPORTS_PER_SOL, SystemProgram } from "@solana/web3.js";
import { assert } from "chai";
import { VerdxBench } from "../target/types/verdx_bench";
import {
  AmbiguousStandard,
  ForClaimant,
  ForRespondent,
  InsufficientEvidence,
  OutOfScope,
  ReasonArg,
  Split,
  Unadjudicable,
  VerdictKindArg,
  appealPda,
  benchPda,
  bytes32,
  compositionCommitment,
  docketPda,
  expectFailure,
  fund,
  jurorPda,
  opinionCommitment,
  opinionPda,
  panelPda,
  rulingPda,
  sleep,
} from "./helpers";

const COMMIT_WINDOW = 5;
const REVEAL_WINDOW = 6;
// Long enough to be past `commit_deadline + reveal_window` with slack for slot
// time. Rounds that fill their panel never wait; only the ones deliberately
// left short of a full reveal set do.
const PAST_REVEAL_MS = (COMMIT_WINDOW + REVEAL_WINDOW + 3) * 1000;

const JUROR_BOND = 0.05 * LAMPORTS_PER_SOL;
const MIN_DEPOSIT = 0.1 * LAMPORTS_PER_SOL;
const JUROR_REWARD_BPS = 6_000;
// Bench policy, kept short here so the escape hatches are actually reachable
// inside a test run. Production values are days, not seconds.
const FILED_WITHDRAW_GRACE = 5;
const FORCE_CLOSE_GRACE = 5;
const PAST_FORCE_CLOSE_MS = (COMMIT_WINDOW + REVEAL_WINDOW + FORCE_CLOSE_GRACE + 4) * 1000;

type Vote = {
  juror: Keypair;
  kind: VerdictKindArg;
  claimantBps: number;
  reason: ReasonArg;
  tag: string;
};

const vote = (
  juror: Keypair,
  kind: VerdictKindArg,
  tag: string,
  claimantBps = 0,
  reason: ReasonArg = null
): Vote => ({ juror, kind, claimantBps, reason, tag });

describe("verdx-bench", () => {
  const provider = anchor.AnchorProvider.env();
  anchor.setProvider(provider);
  const program = anchor.workspace.verdxBench as Program<VerdxBench>;
  const connection = provider.connection;

  const authority = (provider.wallet as anchor.Wallet).payer;
  const treasury = Keypair.generate();
  const filer = Keypair.generate();
  const appellant = Keypair.generate();
  // Five seats: an appeal panel has to be strictly wider than the panel it
  // re-examines, so a 3-juror original needs at least 5 on re-hearing.
  const jurors = Array.from({ length: 5 }, () => Keypair.generate());

  const bench = benchPda();

  // ---- flow helpers ------------------------------------------------------

  async function fileDocket(opts: {
    evidence: string;
    criteria: string;
    disputeClass: string;
    deposit: number;
    payer?: Keypair;
  }): Promise<number> {
    const before = await program.account.bench.fetch(bench);
    const docketId = before.docketCounter.toNumber();
    const payer = opts.payer ?? filer;

    await program.methods
      .fileDocket(
        Array.from(bytes32(opts.evidence)),
        Array.from(bytes32(opts.criteria)),
        opts.disputeClass,
        Keypair.generate().publicKey,
        Keypair.generate().publicKey,
        new anchor.BN(opts.deposit)
      )
      .accountsPartial({
        filer: payer.publicKey,
        bench,
        docket: docketPda(docketId),
        systemProgram: SystemProgram.programId,
      })
      .signers([payer])
      .rpc();

    return docketId;
  }

  /// Open a round and hand back the composition salt, which the seal must
  /// reproduce. The commitment is published here, before any vote exists.
  async function openRound(
    docketId: number,
    round: number,
    panelSize: number,
    label: string
  ) {
    const rosterHash = bytes32(`roster:${label}`);
    const promptHash = bytes32(`prompt:${label}`);
    const salt = bytes32(`composition-salt:${label}`);

    await program.methods
      .openRound(
        panelSize,
        Array.from(
          compositionCommitment({
            docketId,
            round,
            rosterHash,
            promptTemplateHash: promptHash,
            salt,
          })
        ),
        new anchor.BN(COMMIT_WINDOW),
        new anchor.BN(REVEAL_WINDOW)
      )
      .accountsPartial({
        authority: authority.publicKey,
        bench,
        docket: docketPda(docketId),
        panel: panelPda(docketId, round),
        systemProgram: SystemProgram.programId,
      })
      .signers([authority])
      .rpc();

    return { rosterHash, promptHash, salt };
  }

  function voteMaterial(docketId: number, round: number, v: Vote) {
    const rationaleHash = bytes32(`rationale:${docketId}:${round}:${v.tag}`);
    const modelFingerprint = bytes32(`fingerprint:${v.juror.publicKey}`);
    const salt = bytes32(`salt:${docketId}:${round}:${v.tag}`);
    return { rationaleHash, modelFingerprint, salt };
  }

  async function commitVote(docketId: number, round: number, v: Vote) {
    const m = voteMaterial(docketId, round, v);
    await program.methods
      .commitOpinion(
        Array.from(
          opinionCommitment({
            docketId,
            round,
            juror: v.juror.publicKey,
            kind: v.kind,
            claimantBps: v.claimantBps,
            reason: v.reason,
            rationaleHash: m.rationaleHash,
            modelFingerprint: m.modelFingerprint,
            salt: m.salt,
          })
        )
      )
      .accountsPartial({
        juror: v.juror.publicKey,
        bench,
        docket: docketPda(docketId),
        panel: panelPda(docketId, round),
        jurorRecord: jurorPda(v.juror.publicKey),
        opinion: opinionPda(docketId, round, v.juror.publicKey),
        systemProgram: SystemProgram.programId,
      })
      .signers([v.juror])
      .rpc();
    return m;
  }

  async function revealVote(docketId: number, round: number, v: Vote) {
    const m = voteMaterial(docketId, round, v);
    await program.methods
      .revealOpinion(
        v.kind as any,
        v.claimantBps,
        v.reason as any,
        Array.from(m.rationaleHash),
        Array.from(m.modelFingerprint),
        Array.from(m.salt)
      )
      .accountsPartial({
        juror: v.juror.publicKey,
        opinion: opinionPda(docketId, round, v.juror.publicKey),
        panel: panelPda(docketId, round),
        jurorRecord: jurorPda(v.juror.publicKey),
      })
      .signers([v.juror])
      .rpc();
    return m;
  }

  async function sealRound(
    docketId: number,
    round: number,
    composition: { rosterHash: Buffer; promptHash: Buffer; salt: Buffer },
    label: string
  ) {
    await program.methods
      .sealRuling(
        Array.from(bytes32(`ruling-text:${label}`)),
        Array.from(bytes32(`rationale-summary:${label}`)),
        Array.from(composition.rosterHash),
        Array.from(composition.promptHash),
        Array.from(composition.salt)
      )
      .accountsPartial({
        authority: authority.publicKey,
        bench,
        docket: docketPda(docketId),
        panel: panelPda(docketId, round),
        ruling: rulingPda(docketId, round),
        systemProgram: SystemProgram.programId,
      })
      .signers([authority])
      .rpc();
  }

  async function markDissents(docketId: number, round: number, votes: Vote[]) {
    for (const v of votes) {
      await program.methods
        .markDissent()
        .accountsPartial({
          bench,
          opinion: opinionPda(docketId, round, v.juror.publicKey),
          ruling: rulingPda(docketId, round),
          jurorRecord: jurorPda(v.juror.publicKey),
        })
        .rpc();
    }
  }

  // ---- setup -------------------------------------------------------------

  before(async () => {
    for (const kp of [filer, appellant, ...jurors]) {
      await fund(connection, kp.publicKey, 10);
    }

    await program.methods
      .initializeBench(
        treasury.publicKey,
        new anchor.BN(MIN_DEPOSIT),
        3,
        new anchor.BN(JUROR_BOND),
        JUROR_REWARD_BPS,
        new anchor.BN(FILED_WITHDRAW_GRACE),
        new anchor.BN(FORCE_CLOSE_GRACE)
      )
      .accountsPartial({
        authority: authority.publicKey,
        bench,
        systemProgram: SystemProgram.programId,
      })
      .signers([authority])
      .rpc();

    for (const [i, kp] of jurors.entries()) {
      await program.methods
        .enrollJuror(
          Array.from(bytes32(`model:${i}`)),
          Array.from(bytes32(`lens:${i}`))
        )
        .accountsPartial({
          authority: authority.publicKey,
          juror: kp.publicKey,
          bench,
          jurorRecord: jurorPda(kp.publicKey),
          systemProgram: SystemProgram.programId,
        })
        .signers([authority])
        .rpc();
    }

    const state = await program.account.bench.fetch(bench);
    assert.equal(state.docketCounter.toNumber(), 0);
    assert.equal(state.currentRevision, 0);
  });

  // ---- 1. majority ruling, with the minority preserved -------------------

  describe("a 2:1 panel seals, and the dissent survives on chain", () => {
    let docketId: number;
    let composition: {
      rosterHash: Buffer;
      promptHash: Buffer;
      salt: Buffer;
    };
    const panel = () => [
      vote(jurors[0], ForClaimant, "a"),
      vote(jurors[1], ForClaimant, "b"),
      vote(jurors[2], ForRespondent, "c"),
    ];

    it("files, hears and seals", async () => {
      docketId = await fileDocket({
        evidence: "evidence-bundle-0",
        criteria: "criteria-0",
        disputeClass: "escrow-delivery",
        deposit: MIN_DEPOSIT,
      });

      const opened = await openRound(docketId, 0, 3, "d0r0");
      composition = {
        rosterHash: opened.rosterHash,
        promptHash: opened.promptHash,
        salt: opened.salt,
      };

      for (const v of panel()) await commitVote(docketId, 0, v);

      // Every seat is taken, so the commit phase is over and no later
      // commitment can copy a revealed vote.
      const mid = await program.account.panel.fetch(panelPda(docketId, 0));
      assert.equal(mid.committed, 3);
      assert.equal(mid.revealed, 0);

      for (const v of panel()) await revealVote(docketId, 0, v);
      await sealRound(docketId, 0, composition, "d0r0");

      const ruling = await program.account.ruling.fetch(rulingPda(docketId, 0));
      assert.ok(ruling.verdictKind.forClaimant, "majority is ForClaimant");
      assert.equal(ruling.claimantBps, 0);
      assert.isNull(ruling.unadjudicableReason);
      assert.isFalse(ruling.noMajority);
      assert.equal(ruling.revealedCount, 3);
      assert.equal(ruling.dissentCount, 1, "exactly one juror was outside");
      assert.equal(ruling.consensusBps, 6666, "2 of 3, floored");
      assert.deepEqual(
        Buffer.from(ruling.evidenceHash),
        bytes32("evidence-bundle-0"),
        "the seal commits the evidence it was decided on"
      );

      const docket = await program.account.docket.fetch(docketPda(docketId));
      assert.ok(docket.status.sealed);
      assert.equal(docket.sealedRound, 0);
    });

    it("keeps the minority opinion, with its own rationale and fingerprint", async () => {
      await markDissents(docketId, 0, panel());

      const dissenter = jurors[2];
      const opinion = await program.account.jurorOpinion.fetch(
        opinionPda(docketId, 0, dissenter.publicKey)
      );

      assert.isTrue(opinion.isDissent, "the losing opinion is flagged");
      assert.isTrue(opinion.dissentMarked);
      assert.ok(
        opinion.outcome.kind.forRespondent,
        "it still says what it said, not what the majority said"
      );
      assert.deepEqual(
        Buffer.from(opinion.rationaleHash),
        bytes32(`rationale:${docketId}:0:c`),
        "the dissenter's own reasoning is preserved, not the majority's"
      );
      assert.deepEqual(
        Buffer.from(opinion.modelFingerprint),
        bytes32(`fingerprint:${dissenter.publicKey}`)
      );

      for (const winner of [jurors[0], jurors[1]]) {
        const won = await program.account.jurorOpinion.fetch(
          opinionPda(docketId, 0, winner.publicKey)
        );
        assert.isFalse(won.isDissent);
        assert.isTrue(won.dissentMarked, "checked, and found to be a majority");
      }

      const record = await program.account.juror.fetch(
        jurorPda(dissenter.publicKey)
      );
      assert.equal(record.dissents, 1, "per-model minority count moved");

      const state = await program.account.bench.fetch(bench);
      assert.equal(state.totalSealed.toNumber(), 1);
      assert.equal(state.totalOpinions.toNumber(), 3);
      assert.equal(state.totalDissentingOpinions.toNumber(), 1);
      assert.equal(state.totalDissentingCases.toNumber(), 1);
    });

    it("pays the dissenter exactly what it pays the majority", async () => {
      const ruling = await program.account.ruling.fetch(rulingPda(docketId, 0));
      const expected = Math.floor(
        Math.floor((MIN_DEPOSIT * JUROR_REWARD_BPS) / 10_000) / 3
      );
      assert.equal(ruling.rewardPerJuror.toNumber(), expected);
      assert.isAbove(expected, 0);

      const dissenter = jurors[2];
      const before = await connection.getBalance(dissenter.publicKey);
      await program.methods
        .claimJurorReward()
        .accountsPartial({
          juror: dissenter.publicKey,
          opinion: opinionPda(docketId, 0, dissenter.publicKey),
          docket: docketPda(docketId),
          ruling: rulingPda(docketId, 0),
        })
        .signers([dissenter])
        .rpc();
      const after = await connection.getBalance(dissenter.publicKey);

      // Reward less the signature fee; the point is that it went up.
      assert.isAbove(after, before, "a losing opinion is still paid");
    });

    // --- negative controls, run against the same sealed docket ------------

    it("[negative] refuses to seal the same round twice", async () => {
      const text = await expectFailure(
        sealRound(docketId, 0, composition, "d0r0-rewrite"),
        "already in use"
      );
      assert.include(text, "already in use");
    });

    it("[negative] refuses a reveal after the round is closed", async () => {
      await expectFailure(
        revealVote(docketId, 0, vote(jurors[3], ForRespondent, "late")),
        "AccountNotInitialized"
      );
    });

    it("[negative] refuses a reveal whose values do not match the commitment", async () => {
      const other = await fileDocket({
        evidence: "evidence-tamper",
        criteria: "criteria-tamper",
        disputeClass: "work-quality",
        deposit: MIN_DEPOSIT,
      });
      await openRound(other, 0, 3, "tamper");
      const honest = vote(jurors[0], ForClaimant, "honest");
      // Fill the panel first. Reveals do not open until the commit phase is
      // over, and attempting one earlier fails on the phase check instead of
      // on the hash -- which would make this test green without ever
      // exercising commitment verification.
      await commitVote(other, 0, honest);
      await commitVote(other, 0, vote(jurors[1], ForClaimant, "h2"));
      await commitVote(other, 0, vote(jurors[2], ForClaimant, "h3"));

      // Same juror, same salt, different verdict: the recomputed hash cannot
      // reproduce the published commitment.
      const swapped = { ...honest, kind: ForRespondent };
      await expectFailure(revealVote(other, 0, swapped), "CommitmentMismatch");

      // Control: the honest reveal of the same commitment does go through, so
      // the check above rejected the tampering and not the whole code path.
      await revealVote(other, 0, honest);
      const panelState = await program.account.panel.fetch(panelPda(other, 0));
      assert.equal(panelState.revealed, 1, "the honest reveal was accepted");
    });

    it("[negative] refuses a seal whose panel composition does not match the pre-commitment", async () => {
      const other = await fileDocket({
        evidence: "evidence-roster",
        criteria: "criteria-roster",
        disputeClass: "sla-breach",
        deposit: MIN_DEPOSIT,
      });
      const real = await openRound(other, 0, 3, "roster-real");
      const votes = [
        vote(jurors[0], ForClaimant, "r1"),
        vote(jurors[1], ForClaimant, "r2"),
        vote(jurors[2], ForClaimant, "r3"),
      ];
      for (const v of votes) await commitVote(other, 0, v);
      for (const v of votes) await revealVote(other, 0, v);

      // A roster chosen after seeing the result cannot reproduce the hash the
      // operator published before the panel ran.
      await expectFailure(
        sealRound(
          other,
          0,
          {
            rosterHash: bytes32("roster:convenient"),
            promptHash: real.promptHash,
            salt: real.salt,
          },
          "roster-swap"
        ),
        "CompositionMismatch"
      );

      // Control: the committed roster seals fine.
      await sealRound(
        other,
        0,
        {
          rosterHash: real.rosterHash,
          promptHash: real.promptHash,
          salt: real.salt,
        },
        "roster-real"
      );
      const ruling = await program.account.ruling.fetch(rulingPda(other, 0));
      assert.deepEqual(
        Buffer.from(ruling.rosterHash),
        bytes32("roster:roster-real")
      );
    });

    it("[negative] refuses a seal from anyone but the bench authority", async () => {
      const other = await fileDocket({
        evidence: "evidence-authz",
        criteria: "criteria-authz",
        disputeClass: "refund-claim",
        deposit: MIN_DEPOSIT,
      });
      const opened = await openRound(other, 0, 3, "authz");
      const votes = [
        vote(jurors[0], ForClaimant, "z1"),
        vote(jurors[1], ForClaimant, "z2"),
        vote(jurors[2], ForClaimant, "z3"),
      ];
      for (const v of votes) await commitVote(other, 0, v);
      for (const v of votes) await revealVote(other, 0, v);

      const intruder = jurors[4];
      await expectFailure(
        program.methods
          .sealRuling(
            Array.from(bytes32("hijack")),
            Array.from(bytes32("hijack")),
            Array.from(opened.rosterHash),
            Array.from(opened.promptHash),
            Array.from(opened.salt)
          )
          .accountsPartial({
            authority: intruder.publicKey,
            bench,
            docket: docketPda(other),
            panel: panelPda(other, 0),
            ruling: rulingPda(other, 0),
            systemProgram: SystemProgram.programId,
          })
          .signers([intruder])
          .rpc(),
        "ConstraintHasOne"
      );

      // Control: the real authority can still seal it.
      await sealRound(
        other,
        0,
        {
          rosterHash: opened.rosterHash,
          promptHash: opened.promptHash,
          salt: opened.salt,
        },
        "authz"
      );
      const ruling = await program.account.ruling.fetch(rulingPda(other, 0));
      assert.equal(ruling.sealedBy.toBase58(), authority.publicKey.toBase58());
    });

    it("[negative] refuses a claimant share on a label that has no share", async () => {
      const other = await fileDocket({
        evidence: "evidence-bps",
        criteria: "criteria-bps",
        disputeClass: "other",
        deposit: MIN_DEPOSIT,
      });
      await openRound(other, 0, 3, "bps");
      const v = vote(jurors[0], ForClaimant, "bps");
      await commitVote(other, 0, v);
      await commitVote(other, 0, vote(jurors[1], ForClaimant, "bps2"));
      await commitVote(other, 0, vote(jurors[2], ForClaimant, "bps3"));

      await expectFailure(
        program.methods
          .revealOpinion(
            ForClaimant as any,
            5_000,
            null,
            Array.from(voteMaterial(other, 0, v).rationaleHash),
            Array.from(voteMaterial(other, 0, v).modelFingerprint),
            Array.from(voteMaterial(other, 0, v).salt)
          )
          .accountsPartial({
            juror: v.juror.publicKey,
            opinion: opinionPda(other, 0, v.juror.publicKey),
            panel: panelPda(other, 0),
            jurorRecord: jurorPda(v.juror.publicKey),
          })
          .signers([v.juror])
          .rpc(),
        "BpsOnNonSplitVerdict"
      );

      // Control: the same juror, same commitment, share omitted.
      await revealVote(other, 0, v);
      const panelState = await program.account.panel.fetch(panelPda(other, 0));
      assert.equal(panelState.revealed, 1);
    });
  });

  // ---- 2. a juror who commits and never speaks --------------------------

  describe("a juror who never reveals", () => {
    let docketId: number;

    it("still seals on the remaining majority, then slashes the absentee", async () => {
      docketId = await fileDocket({
        evidence: "evidence-absent",
        criteria: "criteria-absent",
        disputeClass: "bounty-completion",
        deposit: MIN_DEPOSIT,
      });
      const opened = await openRound(docketId, 0, 3, "absent");

      const speaking = [
        vote(jurors[0], ForRespondent, "s1"),
        vote(jurors[1], ForRespondent, "s2"),
      ];
      const silent = vote(jurors[2], ForClaimant, "silent");

      for (const v of [...speaking, silent]) await commitVote(docketId, 0, v);
      for (const v of speaking) await revealVote(docketId, 0, v);

      // Two of three revealed, so the round is not over until its window is.
      await expectFailure(
        sealRound(
          docketId,
          0,
          {
            rosterHash: opened.rosterHash,
            promptHash: opened.promptHash,
            salt: opened.salt,
          },
          "absent-early"
        ),
        "RoundStillOpen"
      );

      await sleep(PAST_REVEAL_MS);

      await sealRound(
        docketId,
        0,
        {
          rosterHash: opened.rosterHash,
          promptHash: opened.promptHash,
          salt: opened.salt,
        },
        "absent"
      );

      const ruling = await program.account.ruling.fetch(rulingPda(docketId, 0));
      assert.ok(ruling.verdictKind.forRespondent);
      assert.equal(ruling.panelSize, 3);
      assert.equal(ruling.revealedCount, 2, "the silent juror is not a vote");
      assert.equal(ruling.dissentCount, 0);
      assert.equal(ruling.consensusBps, 10_000, "2 of 2 who spoke");
    });

    it("slashes a first offence at the first tier, never the whole bond", async () => {
      const silent = jurors[2];
      const opinion = opinionPda(docketId, 0, silent.publicKey);

      const before = await program.account.jurorOpinion.fetch(opinion);
      assert.isFalse(before.revealed);
      assert.isFalse(before.slashed);
      assert.equal(before.bondLamports.toNumber(), JUROR_BOND);

      const treasuryBefore = await connection.getBalance(treasury.publicKey);
      await program.methods
        .slashAbsentJuror()
        .accountsPartial({
          treasury: treasury.publicKey,
          bench,
          opinion,
          panel: panelPda(docketId, 0),
          jurorRecord: jurorPda(silent.publicKey),
        })
        .rpc();
      const treasuryAfter = await connection.getBalance(treasury.publicKey);

      const expectedSlash = Math.floor((JUROR_BOND * 1_000) / 10_000);
      assert.equal(treasuryAfter - treasuryBefore, expectedSlash);

      const after = await program.account.jurorOpinion.fetch(opinion);
      assert.isTrue(after.slashed);
      assert.equal(after.bondLamports.toNumber(), JUROR_BOND - expectedSlash);
      assert.isAbove(
        after.bondLamports.toNumber(),
        0,
        "one missed reveal never costs the whole bond"
      );

      const record = await program.account.juror.fetch(
        jurorPda(silent.publicKey)
      );
      assert.equal(record.strikes, 1);
      assert.equal(record.slashedLamports.toNumber(), expectedSlash);
    });

    it("[negative] refuses to slash a juror who did reveal", async () => {
      await expectFailure(
        program.methods
          .slashAbsentJuror()
          .accountsPartial({
            treasury: treasury.publicKey,
            bench,
            opinion: opinionPda(docketId, 0, jurors[0].publicKey),
            panel: panelPda(docketId, 0),
            jurorRecord: jurorPda(jurors[0].publicKey),
          })
          .rpc(),
        "NotAbsent"
      );
    });

    it("[negative] refuses to slash the same absence twice", async () => {
      await expectFailure(
        program.methods
          .slashAbsentJuror()
          .accountsPartial({
            treasury: treasury.publicKey,
            bench,
            opinion: opinionPda(docketId, 0, jurors[2].publicKey),
            panel: panelPda(docketId, 0),
            jurorRecord: jurorPda(jurors[2].publicKey),
          })
          .rpc(),
        "BondAlreadySettled"
      );
    });

    it("returns what the slash left, without deleting the opinion", async () => {
      const silent = jurors[2];
      const opinion = opinionPda(docketId, 0, silent.publicKey);

      await program.methods
        .claimJurorBond()
        .accountsPartial({
          juror: silent.publicKey,
          opinion,
          panel: panelPda(docketId, 0),
        })
        .signers([silent])
        .rpc();

      // The account survives at its rent floor: draining it would let the
      // runtime delete a record the archive is meant to keep.
      const after = await program.account.jurorOpinion.fetch(opinion);
      assert.isTrue(after.bondSettled);
      const info = await connection.getAccountInfo(opinion);
      assert.isNotNull(info, "the opinion account still exists");
    });
  });

  // ---- 3. the panel declines, and the panel fails to converge ------------

  describe("Unadjudicable", () => {
    it("seals when a majority says the case cannot be judged", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-unadj",
        criteria: "criteria-unadj",
        disputeClass: "terms-interpretation",
        deposit: MIN_DEPOSIT,
      });
      const opened = await openRound(docketId, 0, 3, "unadj");

      const votes = [
        vote(jurors[0], Unadjudicable, "u1", 0, InsufficientEvidence),
        vote(jurors[1], Unadjudicable, "u2", 0, InsufficientEvidence),
        vote(jurors[2], ForClaimant, "u3"),
      ];
      for (const v of votes) await commitVote(docketId, 0, v);
      for (const v of votes) await revealVote(docketId, 0, v);
      await sealRound(
        docketId,
        0,
        {
          rosterHash: opened.rosterHash,
          promptHash: opened.promptHash,
          salt: opened.salt,
        },
        "unadj"
      );

      const ruling = await program.account.ruling.fetch(rulingPda(docketId, 0));
      assert.ok(ruling.verdictKind.unadjudicable);
      assert.ok(
        ruling.unadjudicableReason.insufficientEvidence,
        "the reason the majority actually gave"
      );
      assert.isFalse(
        ruling.noMajority,
        "the panel agreed; it agreed the case cannot be judged"
      );
      assert.equal(ruling.dissentCount, 1);
      assert.equal(ruling.claimantBps, 0);

      const docket = await program.account.docket.fetch(docketPda(docketId));
      assert.ok(docket.status.sealed, "it is sealed, but nobody won");
    });

    it("seals a three-way split as Unadjudicable rather than inventing a winner", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-hung",
        criteria: "criteria-hung",
        disputeClass: "outcome-settlement",
        deposit: MIN_DEPOSIT,
      });
      const opened = await openRound(docketId, 0, 3, "hung");

      const votes = [
        vote(jurors[0], ForClaimant, "h1"),
        vote(jurors[1], ForRespondent, "h2"),
        vote(jurors[2], Split, "h3", 4_000),
      ];
      for (const v of votes) await commitVote(docketId, 0, v);
      for (const v of votes) await revealVote(docketId, 0, v);
      await sealRound(
        docketId,
        0,
        {
          rosterHash: opened.rosterHash,
          promptHash: opened.promptHash,
          salt: opened.salt,
        },
        "hung"
      );

      const ruling = await program.account.ruling.fetch(rulingPda(docketId, 0));
      assert.ok(ruling.verdictKind.unadjudicable);
      assert.isTrue(ruling.noMajority, "flagged as a failure to converge");
      assert.ok(ruling.unadjudicableReason.ambiguousStandard);
      assert.equal(ruling.consensusBps, 3333, "1 of 3, floored");
      assert.equal(ruling.dissentCount, 2);

      // Each of the three positions is still readable, including the split's
      // exact division. No tie-break overwrote anyone.
      const split = await program.account.jurorOpinion.fetch(
        opinionPda(docketId, 0, jurors[2].publicKey)
      );
      assert.ok(split.outcome.kind.split);
      assert.equal(split.outcome.claimantBps, 4_000);

      await markDissents(docketId, 0, votes);
      for (const v of votes) {
        const opinion = await program.account.jurorOpinion.fetch(
          opinionPda(docketId, 0, v.juror.publicKey)
        );
        assert.isTrue(
          opinion.isDissent,
          "with no majority, nobody is in the majority"
        );
      }
    });
  });

  // ---- 4. a case nobody could hear --------------------------------------

  describe("a round that never reached quorum", () => {
    it("is dismissed, refunded, and is not a verdict", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-dismiss",
        criteria: "criteria-dismiss",
        disputeClass: "other",
        deposit: MIN_DEPOSIT,
      });
      await openRound(docketId, 0, 3, "dismiss");

      const lone = vote(jurors[0], ForClaimant, "lone");
      await commitVote(docketId, 0, lone);
      await commitVote(docketId, 0, vote(jurors[1], ForClaimant, "q2"));
      await commitVote(docketId, 0, vote(jurors[2], ForClaimant, "q3"));
      await revealVote(docketId, 0, lone);

      await sleep(PAST_REVEAL_MS);

      const sealedBefore = (
        await program.account.bench.fetch(bench)
      ).totalSealed.toNumber();
      const filerBefore = await connection.getBalance(filer.publicKey);

      await program.methods
        .dismissDocket()
        .accountsPartial({
          authority: authority.publicKey,
          filer: filer.publicKey,
          bench,
          docket: docketPda(docketId),
          panel: panelPda(docketId, 0),
        })
        .signers([authority])
        .rpc();

      const docket = await program.account.docket.fetch(docketPda(docketId));
      assert.ok(docket.status.dismissed);

      const filerAfter = await connection.getBalance(filer.publicKey);
      assert.equal(
        filerAfter - filerBefore,
        MIN_DEPOSIT,
        "the filing bond comes back"
      );

      const sealedAfter = (
        await program.account.bench.fetch(bench)
      ).totalSealed.toNumber();
      assert.equal(
        sealedAfter,
        sealedBefore,
        "a dismissal is not a sealed case and must not enter that denominator"
      );
    });
  });

  // ---- 5. appeal ---------------------------------------------------------

  describe("appeal", () => {
    it("re-hears on a wider panel and records what changed", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-appeal",
        criteria: "criteria-appeal",
        disputeClass: "escrow-delivery",
        deposit: MIN_DEPOSIT,
        payer: appellant,
      });

      const first = await openRound(docketId, 0, 3, "ap-r0");
      const round0 = [
        vote(jurors[0], ForClaimant, "a1"),
        vote(jurors[1], ForClaimant, "a2"),
        vote(jurors[2], ForRespondent, "a3"),
      ];
      for (const v of round0) await commitVote(docketId, 0, v);
      for (const v of round0) await revealVote(docketId, 0, v);
      await sealRound(
        docketId,
        0,
        {
          rosterHash: first.rosterHash,
          promptHash: first.promptHash,
          salt: first.salt,
        },
        "ap-r0"
      );

      const docketState = await program.account.docket.fetch(
        docketPda(docketId)
      );
      const required =
        docketState.depositLamports.toNumber() * 2;

      // [negative] an under-funded appeal is refused before anything moves.
      await expectFailure(
        program.methods
          .fileAppeal(new anchor.BN(required - 1))
          .accountsPartial({
            appellant: appellant.publicKey,
            bench,
            docket: docketPda(docketId),
            priorRuling: rulingPda(docketId, 0),
            appeal: appealPda(docketId, 1),
            systemProgram: SystemProgram.programId,
          })
          .signers([appellant])
          .rpc(),
        "AppealDepositTooSmall"
      );

      await program.methods
        .fileAppeal(new anchor.BN(required))
        .accountsPartial({
          appellant: appellant.publicKey,
          bench,
          docket: docketPda(docketId),
          priorRuling: rulingPda(docketId, 0),
          appeal: appealPda(docketId, 1),
          systemProgram: SystemProgram.programId,
        })
        .signers([appellant])
        .rpc();

      // [negative] the appeal panel has to be wider than the one it reviews.
      await expectFailure(
        openRound(docketId, 1, 3, "ap-narrow"),
        "AppealPanelNotWider"
      );

      const second = await openRound(docketId, 1, 5, "ap-r1");
      const round1 = [
        vote(jurors[0], ForRespondent, "b1"),
        vote(jurors[1], ForRespondent, "b2"),
        vote(jurors[2], ForRespondent, "b3"),
        vote(jurors[3], ForClaimant, "b4"),
        vote(jurors[4], ForClaimant, "b5"),
      ];
      for (const v of round1) await commitVote(docketId, 1, v);
      for (const v of round1) await revealVote(docketId, 1, v);
      await sealRound(
        docketId,
        1,
        {
          rosterHash: second.rosterHash,
          promptHash: second.promptHash,
          salt: second.salt,
        },
        "ap-r1"
      );

      await program.methods
        .resolveAppeal()
        .accountsPartial({
          bench,
          appeal: appealPda(docketId, 1),
          priorRuling: rulingPda(docketId, 0),
          ruling: rulingPda(docketId, 1),
        })
        .rpc();

      const appeal = await program.account.appeal.fetch(appealPda(docketId, 1));
      assert.ok(appeal.outcome.reversed, "the outcome value changed");
      assert.isTrue(appeal.heard);
      assert.isTrue(appeal.reversedOutcome);
      assert.ok(appeal.priorOutcome.kind.forClaimant);
      assert.ok(appeal.resultingOutcome.kind.forRespondent);

      // The original ruling is untouched and still readable beside its
      // replacement. That is the only correction path this program has.
      const original = await program.account.ruling.fetch(
        rulingPda(docketId, 0)
      );
      assert.ok(original.verdictKind.forClaimant);
      assert.equal(original.round, 0);
      assert.equal(original.panelSize, 3);

      const revised = await program.account.ruling.fetch(rulingPda(docketId, 1));
      assert.ok(revised.verdictKind.forRespondent);
      assert.equal(revised.panelSize, 5);
      assert.equal(revised.dissentCount, 2);

      const state = await program.account.bench.fetch(bench);
      assert.equal(state.totalAppealsHeard.toNumber(), 1);
      assert.equal(state.totalAppealsReversed.toNumber(), 1);
    });
  });

  // ---- 6. arithmetic and configuration guards ---------------------------

  describe("guards", () => {
    it("[negative] refuses a deposit below the bench minimum", async () => {
      const before = await program.account.bench.fetch(bench);
      const docketId = before.docketCounter.toNumber();
      await expectFailure(
        program.methods
          .fileDocket(
            Array.from(bytes32("e")),
            Array.from(bytes32("c")),
            "other",
            Keypair.generate().publicKey,
            Keypair.generate().publicKey,
            new anchor.BN(MIN_DEPOSIT - 1)
          )
          .accountsPartial({
            filer: filer.publicKey,
            bench,
            docket: docketPda(docketId),
            systemProgram: SystemProgram.programId,
          })
          .signers([filer])
          .rpc(),
        "DepositBelowMinimum"
      );
    });

    it("[negative] refuses a panel outside the allowed range", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-range",
        criteria: "criteria-range",
        disputeClass: "other",
        deposit: MIN_DEPOSIT,
      });
      await expectFailure(openRound(docketId, 0, 2, "too-small"), "PanelSizeOutOfRange");
      await expectFailure(openRound(docketId, 0, 10, "too-big"), "PanelSizeOutOfRange");
      // Control: a legal size opens.
      await openRound(docketId, 0, 3, "in-range");
      const panelState = await program.account.panel.fetch(
        panelPda(docketId, 0)
      );
      assert.equal(panelState.panelSize, 3);
    });

    it("records a bench revision instead of editing the roster in place", async () => {
      await program.methods
        .updateBenchRevision(
          Array.from(bytes32("roster-v2")),
          Array.from(bytes32("prompt-v2")),
          5,
          Array.from(bytes32("note-v2"))
        )
        .accountsPartial({
          authority: authority.publicKey,
          bench,
          revision: anchor.web3.PublicKey.findProgramAddressSync(
            [Buffer.from("revision"), Buffer.from([1, 0, 0, 0])],
            program.programId
          )[0],
          systemProgram: SystemProgram.programId,
        })
        .signers([authority])
        .rpc();

      const state = await program.account.bench.fetch(bench);
      assert.equal(state.currentRevision, 1);
      assert.equal(state.defaultPanelSize, 5);
    });
  });
  // ---- 7. escape hatches: the operator stopped answering -----------------

  describe("escape hatches", () => {
    it("[negative] refuses a withdrawal inside the grace period", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-withdraw",
        criteria: "criteria-withdraw",
        disputeClass: "other",
        deposit: MIN_DEPOSIT,
      });
      // Immediately: the operator has not had its window yet.
      await expectFailure(
        program.methods
          .withdrawDocket()
          .accountsPartial({
            filer: filer.publicKey,
            bench,
            docket: docketPda(docketId),
          })
          .signers([filer])
          .rpc(),
        "GracePeriodActive"
      );

      // Control: the same call succeeds once the grace has elapsed, so the
      // rejection above was the clock and not a broken account list.
      await sleep((FILED_WITHDRAW_GRACE + 3) * 1000);

      const sealedBefore = (
        await program.account.bench.fetch(bench)
      ).totalSealed.toNumber();
      const before = await connection.getBalance(filer.publicKey);

      await program.methods
        .withdrawDocket()
        .accountsPartial({
          filer: filer.publicKey,
          bench,
          docket: docketPda(docketId),
        })
        .signers([filer])
        .rpc();

      const after = await connection.getBalance(filer.publicKey);
      const docket = await program.account.docket.fetch(docketPda(docketId));

      assert.ok(docket.status.dismissed, "a withdrawn docket is not a verdict");
      assert.equal(docket.unbudgetedLamports.toNumber(), 0);
      assert.isAbove(after, before, "the filing bond came back");

      const sealedAfter = (
        await program.account.bench.fetch(bench)
      ).totalSealed.toNumber();
      assert.equal(
        sealedAfter,
        sealedBefore,
        "a withdrawal must not enter the sealed-case denominator"
      );
    });

    it("[negative] refuses a withdrawal once a round has opened", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-opened",
        criteria: "criteria-opened",
        disputeClass: "other",
        deposit: MIN_DEPOSIT,
      });
      await openRound(docketId, 0, 3, "opened");
      await sleep((FILED_WITHDRAW_GRACE + 2) * 1000);

      // Jurors can post bonds against this case from the moment a round opens,
      // so the filer no longer gets to pull it out from under them.
      await expectFailure(
        program.methods
          .withdrawDocket()
          .accountsPartial({
            filer: filer.publicKey,
            bench,
            docket: docketPda(docketId),
          })
          .signers([filer])
          .rpc(),
        "InvalidDocketStatus"
      );
    });

    it("[negative] refuses a withdrawal by anyone but the filer", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-notfiler",
        criteria: "criteria-notfiler",
        disputeClass: "other",
        deposit: MIN_DEPOSIT,
      });
      await sleep((FILED_WITHDRAW_GRACE + 2) * 1000);

      await expectFailure(
        program.methods
          .withdrawDocket()
          .accountsPartial({
            filer: appellant.publicKey,
            bench,
            docket: docketPda(docketId),
          })
          .signers([appellant])
          .rpc(),
        "ConstraintHasOne"
      );

      // Control: the real filer still can.
      await program.methods
        .withdrawDocket()
        .accountsPartial({ filer: filer.publicKey, bench, docket: docketPda(docketId) })
        .signers([filer])
        .rpc();
      const docket = await program.account.docket.fetch(docketPda(docketId));
      assert.ok(docket.status.dismissed);
    });

    it("force-closes an abandoned round so juror bonds move again", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-abandoned",
        criteria: "criteria-abandoned",
        disputeClass: "sla-breach",
        deposit: MIN_DEPOSIT,
      });
      await openRound(docketId, 0, 3, "abandoned");

      const votes = [
        vote(jurors[0], ForClaimant, "ab1"),
        vote(jurors[1], ForClaimant, "ab2"),
        vote(jurors[3], ForClaimant, "ab3"),
      ];
      for (const v of votes) await commitVote(docketId, 0, v);
      // Two of three reveal: quorum for a 3-panel is 2, so this round COULD
      // have been sealed. It is abandoned anyway -- that is the case this
      // instruction exists for.
      await revealVote(docketId, 0, votes[0]);
      await revealVote(docketId, 0, votes[1]);

      await expectFailure(
        program.methods
          .forceCloseRound()
          .accountsPartial({
            closer: appellant.publicKey,
            filer: filer.publicKey,
            bench,
            docket: docketPda(docketId),
            panel: panelPda(docketId, 0),
          })
          .signers([appellant])
          .rpc(),
        "GracePeriodActive"
      );

      // Before the close, the bond is locked behind panel.closed.
      await expectFailure(
        program.methods
          .claimJurorBond()
          .accountsPartial({
            juror: jurors[0].publicKey,
            opinion: opinionPda(docketId, 0, jurors[0].publicKey),
            panel: panelPda(docketId, 0),
          })
          .signers([jurors[0]])
          .rpc(),
        "RoundStillOpen"
      );

      await sleep(PAST_FORCE_CLOSE_MS);

      const filerBefore = await connection.getBalance(filer.publicKey);
      // Closed by a wallet that is neither the authority nor the filer nor a
      // juror. That is the whole point: no privileged party is required.
      await program.methods
        .forceCloseRound()
        .accountsPartial({
          closer: appellant.publicKey,
          filer: filer.publicKey,
          bench,
          docket: docketPda(docketId),
          panel: panelPda(docketId, 0),
        })
        .signers([appellant])
        .rpc();
      const filerAfter = await connection.getBalance(filer.publicKey);

      const panelState = await program.account.panel.fetch(panelPda(docketId, 0));
      assert.isTrue(panelState.closed);
      assert.equal(panelState.rewardBudget.toNumber(), 0);

      const docket = await program.account.docket.fetch(docketPda(docketId));
      assert.ok(docket.status.dismissed);
      assert.equal(
        filerAfter - filerBefore,
        MIN_DEPOSIT,
        "the deposit went back to the filer, not to the operator"
      );

      // The actual liveness fix: bonds move without the authority.
      const jurorBefore = await connection.getBalance(jurors[0].publicKey);
      await program.methods
        .claimJurorBond()
        .accountsPartial({
          juror: jurors[0].publicKey,
          opinion: opinionPda(docketId, 0, jurors[0].publicKey),
          panel: panelPda(docketId, 0),
        })
        .signers([jurors[0]])
        .rpc();
      const jurorAfter = await connection.getBalance(jurors[0].publicKey);
      assert.isAbove(jurorAfter, jurorBefore, "the bond came back");

      // The opinion still exists. A force close unlocks money; it does not
      // erase what the panel said.
      const opinion = await program.account.jurorOpinion.fetch(
        opinionPda(docketId, 0, jurors[0].publicKey)
      );
      assert.isTrue(opinion.revealed);
      assert.ok(opinion.outcome.kind.forClaimant);
    });

    it("force-closes an abandoned appeal round, leaving the prior ruling in force", async () => {
      const docketId = await fileDocket({
        evidence: "evidence-abandoned-appeal",
        criteria: "criteria-abandoned-appeal",
        disputeClass: "escrow-delivery",
        deposit: MIN_DEPOSIT,
        payer: appellant,
      });

      const first = await openRound(docketId, 0, 3, "aa-r0");
      const round0 = [
        vote(jurors[0], ForClaimant, "aa1"),
        vote(jurors[1], ForClaimant, "aa2"),
        vote(jurors[2], ForRespondent, "aa3"),
      ];
      for (const v of round0) await commitVote(docketId, 0, v);
      for (const v of round0) await revealVote(docketId, 0, v);
      await sealRound(
        docketId,
        0,
        { rosterHash: first.rosterHash, promptHash: first.promptHash, salt: first.salt },
        "aa-r0"
      );

      const state = await program.account.docket.fetch(docketPda(docketId));
      const required = state.depositLamports.toNumber() * 2;
      await program.methods
        .fileAppeal(new anchor.BN(required))
        .accountsPartial({
          appellant: appellant.publicKey,
          bench,
          docket: docketPda(docketId),
          priorRuling: rulingPda(docketId, 0),
          appeal: appealPda(docketId, 1),
          systemProgram: SystemProgram.programId,
        })
        .signers([appellant])
        .rpc();

      await openRound(docketId, 1, 5, "aa-r1");
      const round1 = [
        vote(jurors[0], ForRespondent, "ab1"),
        vote(jurors[1], ForRespondent, "ab2"),
        vote(jurors[2], ForRespondent, "ab3"),
        vote(jurors[3], ForRespondent, "ab4"),
        vote(jurors[4], ForRespondent, "ab5"),
      ];
      // All five seats filled, which closes the commit phase; then three of
      // them speak. Quorum for a 5-panel is 3, so this round had the votes to
      // be sealed and was abandoned with them.
      for (const v of round1) await commitVote(docketId, 1, v);
      for (const v of round1.slice(0, 3)) await revealVote(docketId, 1, v);

      await sleep(PAST_FORCE_CLOSE_MS);

      const appellantBefore = await connection.getBalance(appellant.publicKey);
      await program.methods
        .forceCloseAppealRound()
        .accountsPartial({
          closer: filer.publicKey,
          appellant: appellant.publicKey,
          bench,
          docket: docketPda(docketId),
          panel: panelPda(docketId, 1),
          appeal: appealPda(docketId, 1),
        })
        .signers([filer])
        .rpc();
      const appellantAfter = await connection.getBalance(appellant.publicKey);

      const appeal = await program.account.appeal.fetch(appealPda(docketId, 1));
      assert.ok(appeal.outcome.dismissedUnheard);
      assert.isFalse(appeal.heard, "no comparable outcome was ever produced");
      assert.isFalse(appeal.reversedOutcome);
      assert.isAbove(appellantAfter, appellantBefore, "the appeal deposit came back");

      const docket = await program.account.docket.fetch(docketPda(docketId));
      assert.ok(docket.status.sealed, "the docket returns to its sealed state");
      assert.equal(docket.sealedRound, 0, "the ruling in force is still round 0");

      // The original ruling is untouched and still readable.
      const original = await program.account.ruling.fetch(rulingPda(docketId, 0));
      assert.ok(original.verdictKind.forClaimant);
      assert.equal(original.round, 0);

      // No ruling was created for the abandoned round.
      const abandoned = await connection.getAccountInfo(rulingPda(docketId, 1));
      assert.isNull(abandoned, "a force close never invents a ruling");

      // heard=false keeps it out of the reversal denominator.
      const benchState = await program.account.bench.fetch(bench);
      assert.equal(
        benchState.totalAppealsHeard.toNumber(),
        1,
        "still only the one appeal that was actually heard"
      );
    });
  });
});
