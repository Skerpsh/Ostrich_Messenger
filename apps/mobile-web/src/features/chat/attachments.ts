import * as api from "@/api/api";
import { API_URL } from "@/api/config";
import {
  attachmentHash,
  decryptAttachment,
  encryptAttachment,
  matchesAttachmentHash,
  newMessageId,
} from "@/crypto/crypto";
import { downloadSealed, uploadSealed } from "@/platform/files";
import type { Attachment } from "./payload";

// Files of messages: encrypted on this device before uploading, decrypted
// after downloading (crypto.ts); the server only ever has ciphertext.

export const MAX_ATTACHMENT_BYTES = 25 * 1024 * 1024;
export const MAX_ATTACHMENTS = 10;

// A file chosen to send.
export type PickedFile = {
  bytes: Uint8Array;
  name: string;
  mime: string;
  width?: number;
  height?: number;
  // For the preview before sending.
  previewUri?: string;
  // Voice messages.
  duration?: number;
  waveform?: string;
};

export const isImage = (mime: string) => /^image\/(jpeg|png|gif|webp)$/.test(mime);

// A voice message: recorded in the app, so it knows its length.
export const isVoice = (attachment: Attachment) =>
  attachment.mime.startsWith("audio/") && attachment.duration !== undefined;

// "0:07", "12:30".
export function formatDuration(ms: number) {
  const seconds = Math.max(0, Math.round(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

export async function uploadAttachment(
  token: string,
  file: PickedFile,
  // 0–1, where the platform reports it (the web).
  onProgress?: (done: number) => void,
): Promise<Attachment> {
  if (file.bytes.length > MAX_ATTACHMENT_BYTES) {
    throw new api.ApiError("Files can be up to 25 MB", 400);
  }

  const id = newMessageId();
  const { key, sealed } = encryptAttachment(file.bytes);
  const hash = attachmentHash(sealed);

  await uploadSealed(token, id, sealed, hash, onProgress);

  return {
    id,
    key,
    hash,
    name: file.name,
    mime: file.mime,
    size: file.bytes.length,
    ...(file.width && file.height ? { width: file.width, height: file.height } : {}),
    ...(file.duration !== undefined ? { duration: file.duration } : {}),
    ...(file.waveform ? { waveform: file.waveform } : {}),
  };
}

// A downloaded file that is not the one its message names.
export class ChangedFileError extends Error {
  constructor() {
    super("This file is not the one that was sent, so it was not opened");
  }
}

// Checks a downloaded file against the hash its message carries (none in
// older messages), then decrypts it.
export function openSealed(sealed: Uint8Array, attachment: Pick<Attachment, "key" | "hash">) {
  if (!matchesAttachmentHash(sealed, attachment.hash)) {
    throw new ChangedFileError();
  }

  return decryptAttachment(sealed, attachment.key);
}

// Downloads an encrypted file through a short-lived link that carries no
// user id (the server's blob-links.ts). A server without links (older), or
// a link that fails, falls back to downloading with the session.
async function fetchSealed(token: string, id: string) {
  let link: string | undefined;

  try {
    const { url } = await api.getAttachmentLink(token, id);

    if (url.startsWith("/api/blobs/")) {
      link = API_URL + url;
    }
  } catch (e) {
    if (e instanceof api.SessionExpiredError || (e instanceof api.ApiError && e.message === api.ATTACHMENT_NOT_FOUND)) {
      throw e;
    }
  }

  if (link) {
    try {
      return await downloadSealed(token, id, link);
    } catch {
      // Below, the way older servers serve it.
    }
  }

  return downloadSealed(token, id);
}

// Decrypted files, kept in memory for a while (pictures in a chat are
// drawn again and again).
const loaded = new Map<string, Promise<Uint8Array>>();
const KEPT = 40;

export function loadAttachment(token: string, attachment: Attachment): Promise<Uint8Array> {
  let bytes = loaded.get(attachment.id);

  if (!bytes) {
    bytes = fetchSealed(token, attachment.id).then((sealed) => openSealed(sealed, attachment));
    bytes.catch(() => loaded.delete(attachment.id));
    loaded.set(attachment.id, bytes);

    // The oldest go first.
    for (const id of loaded.keys()) {
      if (loaded.size <= KEPT) {
        break;
      }

      loaded.delete(id);
    }
  }

  return bytes;
}

// Forget the decrypted files (logging out).
export function forgetLoadedAttachments() {
  loaded.clear();
}

// Copies attachments on the server for forwarding: new ids, same keys.
export async function copyAttachments(token: string, attachments: Attachment[]) {
  const copies: Attachment[] = [];

  for (const attachment of attachments) {
    const id = newMessageId();
    await api.copyAttachment(token, attachment.id, id);
    copies.push({ ...attachment, id });
  }

  return copies;
}

// "1.2 MB".
export function formatSize(bytes: number) {
  if (bytes < 1024) {
    return `${bytes} B`;
  }

  if (bytes < 1024 * 1024) {
    return `${Math.round(bytes / 1024)} KB`;
  }

  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

// What a message with files says in previews when it has no text.
export function attachmentsLabel(attachments: Attachment[] | undefined) {
  if (!attachments?.length) {
    return "";
  }

  if (attachments.length > 1) {
    return attachments.every((a) => isImage(a.mime))
      ? `🖼 ${attachments.length} photos`
      : `📎 ${attachments.length} files`;
  }

  return isImage(attachments[0].mime)
    ? "🖼 Photo"
    : isVoice(attachments[0])
      ? `🎤 Voice message (${formatDuration(attachments[0].duration ?? 0)})`
      : `📎 ${attachments[0].name}`;
}
