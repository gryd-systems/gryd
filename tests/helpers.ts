import * as anchor from "@coral-xyz/anchor";
import { Program } from "@coral-xyz/anchor";
import { Keypair, PublicKey, LAMPORTS_PER_SOL } from "@solana/web3.js";
import { createHash } from "crypto";
import { VerdxBench } from "../target/types/verdx_bench";

export const PROGRAM_ID = new PublicKey(
  "Y52J7kJcqph4PxWyru5W4eqb9pJw8FdMHxsWVM3xhLW"
);

// Mirrors state.rs. Kept as literals rather than read from the IDL so a silent
// change to either side shows up as a failing test instead of two files
// agreeing with each other about the wrong number.
export const OPINION_DOMAIN = Buffer.from("verdx:opinion:v1");
export const COMPOSITION_DOMAIN = Buffer.from("verdx:composition:v1");
export const BPS_DENOMINATOR = 10_000;

export type VerdictKindArg =
  | { forClaimant: {} }
  | { forRespondent: {} }
  | { split: {} }
  | { unadjudicable: {} };

export type ReasonArg =
  | { insufficientEvidence: {} }
  | { ambiguousStandard: {} }
  | { outOfScope: {} }
  | null;

export const ForClaimant: VerdictKindArg = { forClaimant: {} };
export const ForRespondent: VerdictKindArg = { forRespondent: {} };
export const Split: VerdictKindArg = { split: {} };
export const Unadjudicable: VerdictKindArg = { unadjudicable: {} };

export const InsufficientEvidence: ReasonArg = { insufficientEvidence: {} };
export const AmbiguousStandard: ReasonArg = { ambiguousStandard: {} };
export const OutOfScope: ReasonArg = { outOfScope: {} };

/// Wire tags from state.rs. Written out for the same reason they are written
/// out in Rust: derived-from-order tags break every published commitment the
/// moment somebody reorders an enum.
function verdictTag(kind: VerdictKindArg): number {
  if ("forClaimant" in kind) return 1;
  if ("forRespondent" in kind) return 2;
  if ("split" in kind) return 3;
  return 4;
}

function reasonTag(reason: ReasonArg): number {
  if (reason === null) return 0;
  if ("insufficientEvidence" in reason) return 1;
  if ("ambiguousStandard" in reason) return 2;
  return 3;
}

function u64le(value: number | bigint): Buffer {
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64LE(BigInt(value));
  return buf;
}

function sha256(parts: Buffer[]): Buffer {
  const h = createHash("sha256");
  for (const p of parts) h.update(p);
  return h.digest();
}

/// The juror commitment, recomputed independently of the program.
///
/// This is deliberately a second implementation rather than a call into the
/// program's own helper: if both sides shared one implementation, a wrong hash
/// would still match itself and the commit-reveal check would pass while
/// verifying nothing.
export function opinionCommitment(args: {
  docketId: number;
  round: number;
  juror: PublicKey;
  kind: VerdictKindArg;
  claimantBps: number;
  reason: ReasonArg;
  rationaleHash: Buffer;
  modelFingerprint: Buffer;
  salt: Buffer;
}): Buffer {
  const bps = "split" in args.kind ? args.claimantBps : 0;
  const verdict = Buffer.alloc(4);
  verdict.writeUInt8(verdictTag(args.kind), 0);
  verdict.writeUInt16LE(bps, 1);
  verdict.writeUInt8(reasonTag(args.reason), 3);

  return sha256([
    OPINION_DOMAIN,
    verdict,
    args.rationaleHash,
    args.modelFingerprint,
    args.salt,
    args.juror.toBuffer(),
    u64le(args.docketId),
    Buffer.from([args.round]),
  ]);
}

export function compositionCommitment(args: {
  docketId: number;
  round: number;
  rosterHash: Buffer;
  promptTemplateHash: Buffer;
  salt: Buffer;
}): Buffer {
  return sha256([
    COMPOSITION_DOMAIN,
    args.rosterHash,
    args.promptTemplateHash,
    args.salt,
    u64le(args.docketId),
    Buffer.from([args.round]),
  ]);
}

// --- PDAs -------------------------------------------------------------------

export const benchPda = () =>
  PublicKey.findProgramAddressSync([Buffer.from("bench")], PROGRAM_ID)[0];

export const revisionPda = (revision: number) => {
  const buf = Buffer.alloc(4);
  buf.writeUInt32LE(revision);
  return PublicKey.findProgramAddressSync(
    [Buffer.from("revision"), buf],
    PROGRAM_ID
  )[0];
};

export const jurorPda = (juror: PublicKey) =>
  PublicKey.findProgramAddressSync(
    [Buffer.from("juror"), juror.toBuffer()],
    PROGRAM_ID
  )[0];

export const docketPda = (docketId: number) =>
  PublicKey.findProgramAddressSync(
    [Buffer.from("docket"), u64le(docketId)],
    PROGRAM_ID
  )[0];

export const panelPda = (docketId: number, round: number) =>
  PublicKey.findProgramAddressSync(
    [Buffer.from("panel"), u64le(docketId), Buffer.from([round])],
    PROGRAM_ID
  )[0];

export const opinionPda = (
  docketId: number,
  round: number,
  juror: PublicKey
) =>
  PublicKey.findProgramAddressSync(
    [
      Buffer.from("opinion"),
      u64le(docketId),
      Buffer.from([round]),
      juror.toBuffer(),
    ],
    PROGRAM_ID
  )[0];

export const rulingPda = (docketId: number, round: number) =>
  PublicKey.findProgramAddressSync(
    [Buffer.from("ruling"), u64le(docketId), Buffer.from([round])],
    PROGRAM_ID
  )[0];

export const appealPda = (docketId: number, round: number) =>
  PublicKey.findProgramAddressSync(
    [Buffer.from("appeal"), u64le(docketId), Buffer.from([round])],
    PROGRAM_ID
  )[0];

// --- misc -------------------------------------------------------------------

export function bytes32(seed: string): Buffer {
  return createHash("sha256").update(seed).digest();
}

export const sleep = (ms: number) =>
  new Promise((resolve) => setTimeout(resolve, ms));

/// Fund a local test account. This is the local validator's faucet, not a
/// public-cluster airdrop: it never touches devnet and has no rate limit.
export async function fund(
  connection: anchor.web3.Connection,
  target: PublicKey,
  sol = 5
) {
  const sig = await connection.requestAirdrop(target, sol * LAMPORTS_PER_SOL);
  const latest = await connection.getLatestBlockhash();
  await connection.confirmTransaction({ signature: sig, ...latest }, "confirmed");
}

/// Assert that a transaction fails, and that it fails for the stated reason.
///
/// A bare "it threw" assertion passes when the call blew up on a typo in the
/// account list, which would make a negative test green while testing nothing.
/// The expected error name has to appear in the logs.
export async function expectFailure(
  promise: Promise<unknown>,
  expectedCode: string
): Promise<string> {
  let raised: unknown = null;
  try {
    await promise;
  } catch (err) {
    raised = err;
  }
  if (raised === null) {
    throw new Error(
      `expected failure "${expectedCode}" but the transaction succeeded`
    );
  }
  const text = [
    (raised as any)?.error?.errorCode?.code,
    (raised as any)?.message,
    JSON.stringify((raised as any)?.logs ?? []),
  ].join(" | ");
  if (!text.includes(expectedCode)) {
    throw new Error(
      `expected failure "${expectedCode}" but got a different failure: ${text}`
    );
  }
  return text;
}

export type Ctx = {
  program: Program<VerdxBench>;
  provider: anchor.AnchorProvider;
  authority: Keypair;
  treasury: Keypair;
  jurors: Keypair[];
};
