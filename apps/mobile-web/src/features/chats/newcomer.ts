// An account that has no chat with anyone yet: Saved messages alone does
// not count. The welcome steps (welcome.tsx) stay on screen until then.
export function isNewcomer(chats: readonly { type: string }[]) {
  return chats.every((chat) => chat.type === "saved");
}
