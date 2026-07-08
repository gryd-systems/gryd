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
});
