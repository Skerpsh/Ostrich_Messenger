// Ostrich Nest: downloads of encrypted files from volunteer nests that keep
// copies of them (the server's nests.ts). The server gives up to three
// nests next to its own link; the app tries them in turn, checks each
// file against the SHA-256 its message carries, and on a timeout, an error
// or another file moves on (and tells the server), ending with the main
// server. Without a hash in the message there is nothing to check a nest
// against, so nests are not asked.
//
// No imports, so that it is tested with plain node (mirrors.test.ts).

export type Mirror = { nest: string; url: string };

export type FailureReason = "timeout" | "error" | "hash";

export class MirrorTimeout extends Error {}

// How long one nest gets: ten seconds, plus time for the file at a slow
// 256 KB/s. A nest that is slower than that is skipped.
export function mirrorTimeout(size: number) {
  return 10_000 + Math.ceil(size / 256);
}

function withTimeout<T>(promise: Promise<T>, ms: number) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new MirrorTimeout()), ms);
  });

  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

// The file from the first nest that serves the right one, or null when none
// did (then the caller downloads from the main server).
export async function fromMirrors(
  mirrors: Mirror[],
  size: number,
  download: (url: string) => Promise<Uint8Array>,
  matches: (sealed: Uint8Array) => boolean,
  report: (nest: string, reason: FailureReason) => void,
): Promise<Uint8Array | null> {
  for (const mirror of mirrors) {
    if (!mirror.url.startsWith("https://")) {
      continue;
    }

    try {
      const sealed = await withTimeout(download(mirror.url), mirrorTimeout(size));

      if (matches(sealed)) {
        return sealed;
      }

      report(mirror.nest, "hash");
    } catch (e) {
      report(mirror.nest, e instanceof MirrorTimeout ? "timeout" : "error");
    }
  }

  return null;
}
