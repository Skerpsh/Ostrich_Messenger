import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import Ionicons from "@expo/vector-icons/Ionicons";
import * as Clipboard from "expo-clipboard";
import { Image } from "expo-image";
import { useLocalSearchParams, useRouter } from "expo-router";
import {
  ActivityIndicator,
  FlatList,
  KeyboardAvoidingView,
  Platform,
  Pressable,
  StyleSheet,
  Text,
  TextInput,
  View,
  type TextInputKeyPressEvent,
  type TextInputInstance,
  type ViewInstance,
} from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import ActionMenu, { type ActionMenuItem } from "@/ui/action-menu";
import AppHeader, { HEADER_HEIGHT } from "@/ui/app-header";
import Button from "@/ui/button";
import Avatar from "@/ui/avatar";
import ChatAvatar from "@/features/chats/chat-avatar";
import ChatLookSheet from "@/features/chat/chat-look";
import ChatWallpaper from "@/features/chat/chat-wallpaper";
import DevBadge from "@/ui/dev-badge";
import EmojiPicker from "@/features/chat/emoji-picker";
import ForwardPicker from "@/features/chat/forward-picker";
import GroupInfo from "@/features/groups/group-info";
import IconButton from "@/ui/icon-button";
import MessageBubble from "@/features/chat/message-bubble";
import PhotoViewer from "@/features/chat/photo-viewer";
import Reveal, { Appear, Collapse, Overlay, Swap } from "@/ui/reveal";
import SafetyCode from "@/features/chat/safety-code";
import ServerView, { type ServerViewTarget } from "@/features/chat/server-view";
import SealSheet, { type Sealing } from "@/features/chat/seal-sheet";
import { formatOpening, useSealedLetters } from "@/features/chat/sealed-letter";
import { SEALED_FALLBACK, openingTime, sealLetter, type SealedLetter } from "@/features/chat/sealed";
import TypingDots from "@/ui/typing-dots";
import ScreenEnter, { useLeaveScreen } from "@/ui/screen-enter";
import { RecordButton, RecordingBar, useVoiceRecorder } from "@/features/chat/voice-recorder";
import { noWebOutline } from "@/ui/text-field";
import { useAuth, useCurrentUser, usePrivateKey } from "@/features/auth/auth";
import { useCalls } from "@/features/calls/calls-context";
import { useChats } from "@/features/chats/chats";
import { outgoingAsMessage, useOutbox, type Outgoing } from "@/features/chat/outbox";
import { usePresence, useRealtime } from "@/api/realtime-context";
import { useChatLook, useChatLooks, type ResolvedLook } from "@/features/chat/chat-looks";
import { ChatAccentProvider, useAppTheme } from "@/ui/theme";
import {
  deleteMessage,
  editMessage,
  getGroupMembers,
  getMessages,
  type GroupMember,
  REACTIONS,
  reportRoomMessage,
  type Chat,
  type ChatHistory,
  setBlocked,
  setReaction,
  type Message,
  type Reaction,
  type ReplyPreview,
} from "@/api/api";
import {
  buildRows,
  mergeMessages,
  reconcileHistory,
  time,
  type Row,
} from "@/features/chat/chat-rows";
import { newMessageId, type MessageRef } from "@/crypto/crypto";
import {
  copyAttachments,
  formatSize,
  isImage,
  isVoice,
  loadAttachment,
  MAX_ATTACHMENTS,
  uploadAttachment,
  type PickedFile,
} from "@/features/chat/attachments";
import { saveFile } from "@/platform/files";
import { formatPresence, previewText } from "@/ui/format";
import {
  chatTitle,
  groupMembersTrouble,
  isGroupDistrusted,
  MAX_GROUP_MEMBERS,
  useGroupMembersVersion,
} from "@/features/groups/groups";
import { personaTag } from "@/features/rooms/persona";
import { KEYBOARD_BEHAVIOR, useKeyboardShown } from "@/ui/keyboard";
import { loadCachedMessages, saveCachedMessages } from "@/api/local-cache";
import { mentionedUsernames, plainText } from "@/features/chat/markup";
import { useInvertedWheel } from "@/features/chat/inverted-wheel";
import { useEscape } from "@/ui/keys";
import { LEAVE_MS, useMotion } from "@/ui/motion";
import { linkImage } from "@/features/chat/link-preview";
import { encodePayload, type Attachment, type LinkPreview, type LookEntry } from "@/features/chat/payload";
import type { ChatLook } from "@/features/settings/personalization";
import { photoBytes } from "@/features/settings/wallpaper-photo";
import { useLinkPreview } from "@/features/chat/use-link-preview";
import { fromWebFile, pickDocument, pickPhoto } from "@/features/chat/pick-attachment";
import { useLatest } from "@/ui/use-latest";
import { messagePreview } from "@/features/chats/preview";
import { acceptPeerKey, checkPeerKey } from "@/crypto/known-keys";
import { useIsWide } from "@/ui/layout";
import { encryptForChat, useChatCrypto, type Shown } from "@/features/chat/use-chat-crypto";
import { useStartChat } from "@/features/chats/use-start-chat";
import { useMinuteTick } from "@/ui/use-minute-tick";
import { TOUCH_UI } from "@/platform/touch";
import { radius } from "@/ui/colors";
import PressScale from "@/ui/press-scale";
import { haptic } from "@/ui/haptics";
import { MessagesSkeleton } from "@/ui/skeleton";

const MAX_MESSAGE_LENGTH = 4096;

const INPUT_MIN_HEIGHT = 22;

// Unread messages from which "N unread ↑" shows on opening a chat.
const UNREAD_JUMP_FROM = 10;

// Whether "typing…" may be sent again (every few seconds at most); marks
// it sent.
function typingDue(lastSent: { current: number }) {
  const now = Date.now();

  if (now - lastSent.current < 3000) {
    return false;
  }

  lastSent.current = now;
  return true;
}
const INPUT_MAX_HEIGHT = 140;

// A new screen instance for every chat: nothing of the previous chat
// (history, draft, requests still in flight) can end up in the next one.
export default function ChatRoute() {
  // message: a message to show (a search result).
  const { chatId, message } = useLocalSearchParams<{ chatId: string; message?: string }>();

  // The chat's own accent and wallpaper, if it has them.
  const look = useChatLook(chatId);

  return (
    <ChatAccentProvider accent={look.accent}>
      <ScreenEnter key={chatId}>
        <ChatScreen key={`${chatId}:${message ?? ""}`} chatId={chatId} focusId={message} look={look} />
      </ScreenEnter>
    </ChatAccentProvider>
  );
}

function ChatScreen({ chatId, focusId, look }: { chatId: string; focusId?: string; look: ResolvedLook }) {
  const router = useRouter();
  const { colors } = useAppTheme();
  const insets = useSafeAreaInsets();
  const wide = useIsWide();
  const { withToken } = useAuth();
  const account = useCurrentUser();
  const { status, presence, subscribeChat, subscribeEvents, sendTyping } = useRealtime();
  const {
    chats,
    synced,
    setActiveChat,
    markChatRead,
    setPeerReadAt,
    typing,
    typingUsers,
    updateChatSettings,
    removeChat,
    leaveGroup,
    reload: reloadChats,
    drafts,
    setDraft: storeDraft,
    pinMessage,
  } = useChats();
  const outbox = useOutbox();
  const privateKey = usePrivateKey();
  const calls = useCalls();
  useMinuteTick();

  // Who the chat is with comes from the server's chats list, never from the
  // URL: anyone can craft a link with a misleading name.
  const chat = chats?.find((c) => c.id === chatId) ?? null;
  // Anonymous rooms work like a group without admins, where the user is
  // their persona: its id and name, no avatar.
  const room = chat?.type === "room";
  const selfId = chat?.self_id;
  const selfName = chat?.self_username;
  const user = useMemo(
    () =>
      account && room && selfId
        ? { ...account, id: selfId, username: selfName ?? "…", avatar_id: null, is_developer: false }
        : account,
    [account, room, selfId, selfName],
  );
  const group = chat?.type === "group" || room;
  const saved = chat?.type === "saved";
  // Groups: admins pin and delete others' messages.
  const groupAdmin = group && (chat?.role === "owner" || chat?.role === "admin");
  const peerPresence = usePresence(chat?.user_id ?? undefined);
  const crypto = useChatCrypto(chat);
  const startChat = useStartChat();

  const [messages, setMessages] = useState<Message[] | null>(null);
  const motion = useMotion();
  // The composer sits on the keyboard: no room for the bar below then.
  const keyboardShown = useKeyboardShown();
  // Messages newer than this come in animated (not the history).
  const [openedAt] = useState(() => Date.now());
  const [error, setError] = useState<string | null>(null);
  // Unsent text, kept per chat on this device.
  const [draft, setDraft] = useState(() => drafts[chatId] ?? "");
  const [sending, setSending] = useState(false);
  const [inputHeight, setInputHeight] = useState(INPUT_MIN_HEIGHT);
  // Where the cursor is in the draft (for @mention suggestions).
  const [cursor, setCursor] = useState<number | null>(null);
  const [scrolledUp, setScrolledUp] = useState(false);
  // Where unread messages started when the chat was opened.
  const [unreadAfter, setUnreadAfter] = useState<string | null>(null);
  // The "to the first unread" button was used (or is not needed any more).
  const [unreadJumped, setUnreadJumped] = useState(false);
  // The message the next one replies to.
  const [replyTo, setReplyTo] = useState<Message | null>(null);
  // Long-pressed message: its actions are shown.
  const [menuFor, setMenuFor] = useState<Message | null>(null);
  // Briefly highlighted after jumping to it from a quote.
  const [highlightedId, setHighlightedId] = useState<string | null>(null);
  // Older history (loaded while scrolling up).
  const [hasMore, setHasMore] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  // The own message being edited in the composer.
  const [editing, setEditing] = useState<Message | null>(null);
  // The chat's menu (search, safety code, pin, mute, block, delete).
  const [chatMenu, setChatMenu] = useState(false);
  const [showSafetyCode, setShowSafetyCode] = useState(false);
  const [serverView, setServerView] = useState<ServerViewTarget | null>(null);
  // The next message is sent as a sealed letter (features/chat/sealed.ts).
  const [sealing, setSealing] = useState<Sealing | null>(null);
  const [showSeal, setShowSeal] = useState(false);
  // Groups: the members (for names, presence and the group's screen).
  const [members, setMembers] = useState<GroupMember[] | null>(null);
  const [showGroupInfo, setShowGroupInfo] = useState(false);
  // Rooms: the names of who is in it.
  const [showRoomMembers, setShowRoomMembers] = useState(false);
  // The chat's "Wallpaper & color".
  const [showLook, setShowLook] = useState(false);
  // The messages being forwarded (choosing the chat).
  const [forwarding, setForwarding] = useState<Message[] | null>(null);
  // Choosing messages (copy, forward, delete several): their ids; null
  // when not choosing. Deleting takes a second tap.
  const [selected, setSelected] = useState<Set<string> | null>(null);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  // Files chosen for the next message, and the menu to choose them.
  const [picked, setPicked] = useState<PickedFile[]>([]);
  const [attachMenu, setAttachMenu] = useState(false);
  // Emoji for the message being written, and for a reaction.
  const [emojiOpen, setEmojiOpen] = useState(false);
  const [reactingTo, setReactingTo] = useState<Message | null>(null);
  // The photo shown on the whole screen (its id).
  const [viewing, setViewing] = useState<string | null>(null);
  // Uploading the chosen files, and how far (0–1, where known).
  const [uploading, setUploading] = useState(false);
  const [uploadProgress, setUploadProgress] = useState<number | null>(null);
  // Web: files dragged over the chat.
  const [dragging, setDragging] = useState(false);
  const screenRef = useRef<ViewInstance>(null);
  // The other member's key differs from the one this device saw before.
  const [keyChanged, setKeyChanged] = useState(false);
  // Search in the loaded messages.
  const [searching, setSearching] = useState(false);
  const [query, setQuery] = useState("");
  const [matchIndex, setMatchIndex] = useState(0);
  const lastTypingSent = useRef(0);

  const inputRef = useRef<TextInputInstance>(null);
  // Focusing the input is asked for here and done after the render.
  const [focusRequest, setFocusRequest] = useState(0);
  const requestFocus = () => setFocusRequest((n) => n + 1);

  useEffect(() => {
    if (focusRequest > 0) {
      inputRef.current?.focus();
    }
  }, [focusRequest]);
  const listRef = useRef<FlatList<Row>>(null);
  const listWrapRef = useRef<ViewInstance>(null);
  // Web: mouse wheels and touchpads on the upside-down list.
  useInvertedWheel(
    listWrapRef,
    listRef as RefObject<{ getScrollableNode?: () => HTMLElement | null }>,
    messages !== null,
  );
  const firstLoad = useRef(true);

  // The web slides the chat out first.
  const leaveScreen = useLeaveScreen();
  const goBack = () =>
    leaveScreen(() => (router.canGoBack() ? router.back() : router.replace("/chats")));

  // Incoming messages of the chat on screen are read right away.
  useEffect(() => {
    setActiveChat(chatId);
    return () => setActiveChat(null);
  }, [chatId, setActiveChat]);

  // Compare the other member's key with the one seen before on this device.
  const ownId = user?.id;
  const peerId = chat?.user_id;
  const peerKey = chat?.public_key;
  // The group's signed members, as groups.ts last checked them.
  useGroupMembersVersion();
  const membersTrouble = chat?.type === "group" ? groupMembersTrouble(chat.id) : null;
  const peerSigningKey = chat?.signing_key ?? null;

  useEffect(() => {
    if (!ownId || !peerId || !peerKey) {
      return;
    }

    let current = true;

    checkPeerKey(ownId, peerId, peerKey, peerSigningKey)
      .then((state) => current && setKeyChanged(state === "changed"))
      .catch(() => {});

    return () => {
      current = false;
    };
  }, [ownId, peerId, peerKey, peerSigningKey]);

  const confirmPeerKey = async () => {
    if (ownId && peerId && peerKey) {
      await acceptPeerKey(ownId, peerId, peerKey, peerSigningKey);
    }

    setKeyChanged(false);
    setShowSafetyCode(false);
  };

  // A group's members, again whenever the group changes.
  const memberCount = chat?.member_count;
  const groupUpdated = group ? chat?.updated_at : undefined;

  const loadMembers = useCallback(() => {
    withToken((t) => getGroupMembers(t, chatId)).then(setMembers, () => {});
  }, [withToken, chatId]);

  useEffect(() => {
    if (group) {
      loadMembers();
    }
  }, [group, memberCount, groupUpdated, loadMembers]);

  const memberNames = useMemo(
    () => new Map((members ?? []).map((m) => [m.id, m.username])),
    [members],
  );

  // The newest history; after a reconnect it also drops what was deleted
  // meanwhile.
  const applyHistory = useCallback(
    (history: ChatHistory) => {
      setMessages((current) =>
        reconcileHistory(current ?? [], history.messages, !history.has_more),
      );
      setPeerReadAt(chatId, history.peer_last_read_at);
      setError(null);

      if (firstLoad.current) {
        firstLoad.current = false;
        setUnreadAfter(history.last_read_at);
        setHasMore(history.has_more);
      }

      const newest = history.messages[history.messages.length - 1];

      if (
        newest &&
        newest.sender_id !== ownId &&
        (!history.last_read_at ||
          time(newest.created_at) > time(history.last_read_at))
      ) {
        markChatRead(chatId, newest);
      }
    },
    [chatId, setPeerReadAt, markChatRead, ownId],
  );

  const loadHistory = useCallback(
    () =>
      withToken((t) => getMessages(t, chatId)).then(applyHistory, (e) => {
        setMessages((current) => current ?? []);
        setError(e instanceof Error ? e.message : "Failed to load messages");
      }),
    [chatId, withToken, applyHistory],
  );

  // Older messages, when scrolled to the top of what is loaded.
  const loadOlder = useCallback(async () => {
    const oldest = messages?.[0];

    if (!hasMore || loadingOlder || !oldest) {
      return;
    }

    setLoadingOlder(true);

    try {
      const history = await withToken((t) => getMessages(t, chatId, oldest.id));
      setMessages((current) => mergeMessages(current ?? [], history.messages));
      setHasMore(history.has_more);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to load messages");
    } finally {
      setLoadingOlder(false);
    }
  }, [messages, hasMore, loadingOlder, withToken, chatId]);

  // A deleted message shrinks away first (Collapse), then leaves the list
  // (dropped: when it has, or a moment later if it is not on the screen).
  const [leavingIds, setLeavingIds] = useState<ReadonlySet<string>>(new Set());

  const dropped = useCallback((id: string) => {
    setMessages((current) => current?.filter((m) => m.id !== id) ?? current);
    setLeavingIds((current) => {
      if (!current.has(id)) {
        return current;
      }

      const next = new Set(current);
      next.delete(id);
      return next;
    });
  }, []);

  const dropMessage = useCallback(
    (id: string) => {
      if (motion === "off") {
        dropped(id);
        return;
      }

      setLeavingIds((current) => new Set(current).add(id));
      setTimeout(() => dropped(id), LEAVE_MS[motion] + 600);
    },
    [motion, dropped],
  );

  // Edits, deletions and reactions from any device; the chat being deleted.
  useEffect(
    () =>
      subscribeEvents({
        onEvent: (event) => {
          if (event.type === "message_updated" && event.message.chat_id === chatId) {
            setMessages((current) =>
              current?.map((m) => (m.id === event.message.id ? event.message : m)) ??
              current,
            );
          } else if (event.type === "message_deleted" && event.chatId === chatId) {
            dropMessage(event.messageId);
          } else if (event.type === "reactions" && event.chatId === chatId) {
            setMessages((current) =>
              current?.map((m) =>
                m.id === event.messageId ? { ...m, reactions: event.reactions } : m,
              ) ?? current,
            );
          } else if (event.type === "chat_deleted" && event.chatId === chatId) {
            router.replace("/chats");
          }
        },
      }),
    [subscribeEvents, chatId, router, dropMessage],
  );

  // The history saved on the device shows until the server answers (and
  // when offline); what the server sends is saved again. Not a room's:
  // public, and the server keeps it.
  const cacheOwner = chat && !room ? account?.id : undefined;

  useEffect(() => {
    if (!cacheOwner) {
      return;
    }

    let current = true;

    loadCachedMessages(cacheOwner, chatId).then((cached) => {
      if (current && cached?.length) {
        setMessages((loaded) => loaded ?? cached);
      }
    });

    return () => {
      current = false;
    };
  }, [cacheOwner, chatId]);

  useEffect(() => {
    if (!cacheOwner || messages === null) {
      return;
    }

    const timer = setTimeout(() => saveCachedMessages(cacheOwner, chatId, messages), 1000);

    return () => clearTimeout(timer);
  }, [cacheOwner, chatId, messages]);

  // Initial history, also when the realtime connection is down. History
  // is reloaded after every join as well, so nothing sent while
  // disconnected is missed.
  useEffect(() => {
    loadHistory();

    return subscribeChat(chatId, {
      onJoined: loadHistory,
      onMessage: (message) =>
        setMessages((current) => mergeMessages(current ?? [], [message])),
    });
  }, [chatId, subscribeChat, loadHistory]);

  // Messages the server accepted from the outbox (also without the
  // realtime connection).
  useEffect(
    () =>
      outbox.subscribeSent((message) => {
        if (message.chat_id === chatId) {
          setMessages((current) => mergeMessages(current ?? [], [message]));
        }
      }),
    [outbox, chatId],
  );

  // The history with the own messages still on their way.
  const shownMessages = useMemo(() => {
    const loaded = messages ?? [];
    const pending = outbox.outgoing
      .filter((o) => o.chatId === chatId && !loaded.some((m) => m.id === o.id))
      .map(outgoingAsMessage);

    return pending.length ? mergeMessages(loaded, pending) : loaded;
  }, [messages, outbox.outgoing, chatId]);

  const outgoingOf = (message: Message): Outgoing | undefined =>
    (message as Message & { outgoing?: Outgoing }).outgoing;

  // Decrypted once per message.
  const decrypted = useMemo(
    () => new Map(shownMessages.map((m) => [m.id, crypto.decrypt(m)])),
    [shownMessages, crypto],
  );

  // Sealed letters open by themselves when their time comes; an opened
  // one is shown as what it carries.
  const sealedLetters = useMemo(
    () =>
      new Map(
        [...decrypted].flatMap(([id, shown]): [string, SealedLetter][] =>
          shown.status === "ok" && shown.sealed ? [[id, shown.sealed]] : [],
        ),
      ),
    [decrypted],
  );
  const letters = useSealedLetters(sealedLetters);
  const texts = useMemo(() => {
    const shown = new Map(decrypted);

    for (const [id, letter] of sealedLetters) {
      const state = letters.get(id);

      if (state?.status === "opened") {
        shown.set(id, { ...shown.get(id)!, ...state.payload, sealed: { ...letter, opened: true } });
      }
    }

    return shown;
  }, [decrypted, sealedLetters, letters]);
  const textOf = (message: MessageRef & { content: string }): Shown =>
    texts.get(message.id) ?? crypto.decrypt(message);

  // Unread when the chat was opened: from this many on, a button leads to
  // the first of them.
  const unreadCount = useMemo(
    () =>
      unreadAfter
        ? shownMessages.filter(
            (m) => m.sender_id !== user?.id && m.kind !== "system" && time(m.created_at) > time(unreadAfter),
          ).length
        : 0,
    [shownMessages, unreadAfter, user?.id],
  );

  // The chat's photos, oldest first (the viewer goes through them).
  const photos = useMemo(
    () =>
      shownMessages.flatMap((m) =>
        (texts.get(m.id)?.attachments ?? []).filter((a) => isImage(a.mime)),
      ),
    [shownMessages, texts],
  );

  const rows = useMemo(
    () => buildRows(shownMessages, user?.id, unreadAfter),
    [shownMessages, user?.id, unreadAfter],
  );

  // Search: matching messages, newest first.
  const matches = useMemo(() => {
    const needle = query.trim().toLowerCase();

    if (!searching || !needle) {
      return [];
    }

    return shownMessages
      .filter((m) => plainText(texts.get(m.id)?.text ?? "").toLowerCase().includes(needle))
      .map((m) => m.id)
      .reverse();
  }, [searching, query, shownMessages, texts]);

  const showError = (e: unknown, fallback: string) =>
    setError(e instanceof Error ? e.message : fallback);

  // "Wallpaper & color" for everyone in the chat: a message carrying the
  // look, its photo encrypted and uploaded like a file. null: reset.
  const shareLook = async (chosen: ChatLook | null, photo: string | null) => {
    if (!user || !crypto.canEncrypt) {
      throw new Error(
        group ? "The group's key has not loaded yet" : `@${chat?.username ?? "…"} has not set up end-to-end encryption yet`,
      );
    }

    const uploaded = photo
      ? await withToken((t) => uploadAttachment(t, { bytes: photoBytes(photo), name: "wallpaper.jpg", mime: "image/jpeg" }))
      : null;
    const id = newMessageId();
    const content = crypto.encrypt(
      encodePayload({
        text: chosen ? "🎨 Set a new wallpaper for the chat" : "🎨 Reset the chat's wallpaper",
        look: chosen
          ? {
              ...(chosen.accent ? { accent: chosen.accent } : {}),
              ...(chosen.wallpaper ? { wallpaper: chosen.wallpaper } : {}),
              ...(uploaded ? { photo: uploaded } : {}),
            }
          : {},
      }),
      id,
    );

    outbox.send({
      id,
      chatId,
      senderId: user.id,
      content,
      replyTo: null,
      attachments: uploaded ? [uploaded.id] : [],
    });
    listRef.current?.scrollToOffset({ offset: 0, animated: true });
  };

  // The newest look set for everyone (in groups: by an admin) is the chat's.
  const { recordShared } = useChatLooks();

  useEffect(() => {
    if (group && !members) {
      return;
    }

    const admins = new Set(
      (members ?? []).filter((m) => m.role === "owner" || m.role === "admin").map((m) => m.id),
    );
    let newest: { message: Message; look: LookEntry } | null = null;

    for (const message of shownMessages) {
      const look = texts.get(message.id)?.look;

      if (
        look &&
        (!group || admins.has(message.sender_id)) &&
        (!newest || message.created_at > newest.message.created_at)
      ) {
        newest = { message, look };
      }
    }

    if (newest) {
      recordShared(chatId, newest.look, newest.message);
    }
  }, [shownMessages, texts, members, group, chatId, recordShared]);

  const startCall = async (video = false) => {
    if (!chat) {
      return;
    }

    if (keyChanged) {
      setError(`@${chat.username}'s security key has changed: compare the safety code first`);
      setShowSafetyCode(true);
      return;
    }

    const problem = await calls.startCall(chat, video);

    if (problem) {
      setError(problem);
    }
  };

  // The preview of the link being written about (phones).
  const linkPreview = useLinkPreview(draft, picked.length === 0 && !editing);

  // A voice message is sent on its own, the draft and the files stay.
  const send = async (voiceNote?: PickedFile) => {
    const content = voiceNote ? "" : draft.trim();
    const files = voiceNote ? [voiceNote] : picked;

    if ((!content && files.length === 0) || sending || uploading || keyChanged) {
      return;
    }

    if (editing && !voiceNote) {
      if (!content) {
        return;
      }

      const target = editing;
      setSending(true);
      setDraft(drafts[chatId] ?? "");
      setEditing(null);
      setInputHeight(INPUT_MIN_HEIGHT);

      try {
        // The files stay; only the text changes (and the link preview
        // goes if its link does).
        const { attachments: kept, link: keptLink } = textOf(target);
        const payload = encodePayload({
          text: content,
          attachments: kept,
          ...(keptLink && content.includes(keptLink.url) ? { link: keptLink } : {}),
        });
        const updated = await withToken((t) =>
          editMessage(t, chatId, target.id, crypto.encrypt(payload, target.id)),
        );
        setMessages((current) =>
          current?.map((m) => (m.id === updated.id ? updated : m)) ?? current,
        );
        setError(null);
      } catch (e) {
        setDraft(content);
        setEditing((current) => current ?? target);
        showError(e, "Failed to edit the message");
      } finally {
        setSending(false);
        inputRef.current?.focus();
      }

      return;
    }

    if (!user || !crypto.canEncrypt) {
      showError(
        null,
        group
          ? "The group's key has not loaded yet"
          : `@${chat?.username ?? "…"} has not set up end-to-end encryption yet`,
      );
      return;
    }

    // Files are encrypted and uploaded first (that needs the network);
    // the message then goes through the outbox like any other.
    let attachments: Attachment[] = [];

    if (files.length > 0) {
      setUploading(true);
      setUploadProgress(null);

      const total = files.reduce((sum, file) => sum + file.bytes.length, 0) || 1;
      let done = 0;

      try {
        for (const file of files) {
          attachments.push(
            await withToken((t) =>
              uploadAttachment(t, file, (part) =>
                setUploadProgress((done + part * file.bytes.length) / total),
              ),
            ),
          );
          done += file.bytes.length;
        }
      } catch (e) {
        showError(e, "Failed to upload the file");
        attachments = [];

        // Kept, to be sent again with the send button.
        if (voiceNote) {
          setPicked((current) => [...current, voiceNote].slice(0, MAX_ATTACHMENTS));
        }

        return;
      } finally {
        setUploading(false);
      }
    }

    // The link preview (phones), its picture uploaded like a file; without
    // the picture if that fails.
    let link: LinkPreview | undefined;
    const preview = !voiceNote && files.length === 0 ? linkPreview.preview : null;

    if (preview && content.includes(preview.url)) {
      const { image: imageUrl, ...texts } = preview.meta;
      link = { url: preview.url, ...texts };

      if (imageUrl) {
        setUploading(true);

        try {
          const image = await linkImage(imageUrl);

          if (image) {
            link.image = await withToken((t) => uploadAttachment(t, image));
          }
        } catch {
          // Sent without it.
        } finally {
          setUploading(false);
        }
      }
    }

    const id = newMessageId();
    let encrypted: string;
    // Sealed: the payload is time-locked inside the message, which says so
    // to clients that do not know sealed letters.
    const seal = sealing;
    let deliverAt: string | undefined;

    try {
      const inner = encodePayload({ text: content, attachments, link });

      if (seal) {
        const letter = await sealLetter(inner, seal.opensAt, seal.surprise);
        const opens = new Date(openingTime(letter.round));
        // A surprise: the server keeps it from the others until it opens.
        deliverAt = seal.surprise ? opens.toISOString() : undefined;
        encrypted = crypto.encrypt(
          encodePayload({
            text: `${SEALED_FALLBACK}: it opens on ${opens.toUTCString()}`,
            sealed: letter,
          }),
          id,
        );
        setSealing(null);
      } else {
        encrypted = crypto.encrypt(inner, id);
      }
    } catch (e) {
      showError(e, "Failed to send message");
      return;
    }

    // Groups: the server is told whom it mentions, to notify them.
    const mentioned = new Set(mentionedUsernames(content));
    const mentions = group
      ? (members ?? [])
          .filter((m) => m.id !== user.id && mentioned.has(m.username.toLowerCase()))
          .map((m) => m.id)
      : [];

    // Shown at once and sent in the background (again later if offline).
    outbox.send({
      id,
      chatId,
      senderId: user.id,
      content: encrypted,
      replyTo: replyTo ? replyPreview(replyTo) : null,
      attachments: [...attachments, ...(link?.image ? [link.image] : [])].map((a) => a.id),
      ...(mentions.length ? { mentions } : {}),
      ...(deliverAt ? { deliverAt } : {}),
    });

    if (!voiceNote) {
      setDraft("");
      storeDraft(chatId, "");
      setPicked([]);
      setInputHeight(INPUT_MIN_HEIGHT);
    }

    // Own messages end the "unread" section.
    setUnreadAfter(null);
    setReplyTo(null);
    setError(null);
    listRef.current?.scrollToOffset({ offset: 0, animated: true });
    inputRef.current?.focus();
  };

  // Adds a photo or a file to the next message.
  const attach = async (kind: "photo" | "file") => {
    setAttachMenu(false);

    try {
      const file = await (kind === "photo" ? pickPhoto() : pickDocument());

      if (file) {
        setPicked((current) => [...current, file].slice(0, MAX_ATTACHMENTS));
      }
    } catch (e) {
      showError(e, "Failed to open the file");
    }
  };

  const voice = useVoiceRecorder({
    onDone: (file) => send(file),
    onError: (message) => setError(message),
  });

  const closeViewer = useCallback(() => setViewing(null), []);

  // A search result: shown once its message is loaded.
  const [focused, setFocused] = useState(false);
  const focusRow = focusId && !focused ? rows.findIndex((row) => row.type === "message" && row.message.id === focusId) : -1;

  useEffect(() => {
    if (focusRow < 0 || !focusId) {
      return;
    }

    const timer = setTimeout(() => {
      setFocused(true);
      listRef.current?.scrollToIndex({ index: focusRow, animated: true, viewPosition: 0.5 });
      setHighlightedId(focusId);
      setTimeout(() => setHighlightedId((current) => (current === focusId ? null : current)), 1600);
    }, 300);

    return () => clearTimeout(timer);
  }, [focusRow, focusId]);

  const jumpToUnread = () => {
    const index = rows.findIndex((row) => row.type === "unread");

    setUnreadJumped(true);

    if (index >= 0) {
      // Inverted list: the line goes near the top of the screen.
      listRef.current?.scrollToIndex({ index, animated: true, viewPosition: 0.9 });
    }
  };

  // Web: files pasted into the input or dropped on the chat.
  const addFiles = async (files: File[]) => {
    if (editing || uploading) {
      return;
    }

    for (const file of files) {
      try {
        const picked = await fromWebFile(file);
        setPicked((current) => [...current, picked].slice(0, MAX_ATTACHMENTS));
      } catch (e) {
        showError(e, "Failed to add the file");
      }
    }

    requestFocus();
  };

  const addFilesRef = useLatest(addFiles);
  const canDrop = Boolean(chat) && !chat?.blocked && !chat?.blocked_by_me;

  useEffect(() => {
    if (Platform.OS !== "web" || !canDrop) {
      return;
    }

    const input = inputRef.current as unknown as HTMLElement | null;
    const screen = screenRef.current as unknown as HTMLElement | null;
    const hasFiles = (event: DragEvent) => Boolean(event.dataTransfer?.types.includes("Files"));

    const onPaste = (event: ClipboardEvent) => {
      const files = [...(event.clipboardData?.files ?? [])];

      if (files.length > 0) {
        event.preventDefault();
        addFilesRef.current(files);
      }
    };

    const onDragOver = (event: DragEvent) => {
      if (hasFiles(event)) {
        event.preventDefault();
        setDragging(true);
      }
    };

    const onDragLeave = (event: DragEvent) => {
      // Left the chat, not just moved between its parts.
      if (!screen?.contains(event.relatedTarget as Node | null)) {
        setDragging(false);
      }
    };

    const onDrop = (event: DragEvent) => {
      setDragging(false);

      if (hasFiles(event)) {
        event.preventDefault();
        addFilesRef.current([...(event.dataTransfer?.files ?? [])]);
      }
    };

    input?.addEventListener("paste", onPaste);
    screen?.addEventListener("dragover", onDragOver);
    screen?.addEventListener("dragleave", onDragLeave);
    screen?.addEventListener("drop", onDrop);

    return () => {
      input?.removeEventListener("paste", onPaste);
      screen?.removeEventListener("dragover", onDragOver);
      screen?.removeEventListener("dragleave", onDragLeave);
      screen?.removeEventListener("drop", onDrop);
    };
  }, [canDrop, addFilesRef]);

  // Saves the files of a message.
  const saveAttachments = async (message: Message) => {
    setMenuFor(null);

    try {
      for (const attachment of textOf(message).attachments ?? []) {
        const bytes = await withToken((t) => loadAttachment(t, attachment));
        await saveFile(bytes, attachment.name, attachment.mime);
      }
    } catch (e) {
      showError(e, "Failed to save the file");
    }
  };

  // The quote of a reply, as the server would show it.
  const replyPreview = (message: Message): ReplyPreview => ({
    id: message.id,
    sender_id: message.sender_id,
    sender_username:
      message.sender_id === user?.id ? (user?.username ?? "") : (chat?.username ?? message.sender_username),
    sender_is_developer:
      message.sender_id === user?.id ? Boolean(user?.is_developer) : Boolean(chat?.is_developer),
    content: message.content,
  });

  // Forwards a message: its text and files, encrypted for the other chat,
  // with whom it comes from. Files are copied on the server (same keys).
  // Forwards messages in their order, then opens the chat they went to.
  const forward = async (messages: Message[], target: Chat) => {
    setForwarding(null);
    setSelected(null);

    for (const message of messages) {
      if (!(await forwardOne(message, target))) {
        return;
      }
    }

    router.navigate({ pathname: "/chats/[chatId]", params: { chatId: target.id } });
  };

  const forwardOne = async (message: Message, target: Chat) => {
    if (!user || !privateKey) {
      return false;
    }

    const shown = textOf(message);

    if (shown.sealed && !shown.sealed.opened) {
      showError(null, "A sealed letter can be forwarded once it opens");
      return false;
    }

    const from =
      shown.forwardedFrom ??
      (message.sender_id === user.id ? user.username : (chat?.username ?? message.sender_username));

    let attachments: Attachment[] = [];
    let link = shown.link;

    try {
      attachments = await withToken((t) => copyAttachments(t, shown.attachments ?? []));
    } catch (e) {
      showError(e, "Failed to forward the files");
      return false;
    }

    // The preview's picture is copied too; without it if that fails (it
    // may be gone from the server).
    if (link?.image) {
      const { image, ...rest } = link;

      try {
        const [copy] = await withToken((t) => copyAttachments(t, [image]));
        link = { ...rest, image: copy };
      } catch {
        link = rest;
      }
    }

    const id = newMessageId();
    let content: string;

    try {
      content = encryptForChat(
        target,
        encodePayload({ text: shown.text, forwardedFrom: from, attachments, link }),
        { id, sender_id: user.id },
        privateKey,
      );
    } catch (e) {
      showError(e, "Failed to forward the message");
      return false;
    }

    outbox.send({
      id,
      chatId: target.id,
      senderId: user.id,
      content,
      replyTo: null,
      attachments: [...attachments, ...(link?.image ? [link.image] : [])].map((a) => a.id),
    });

    return true;
  };

  // --- choosing messages ---

  const chosen = shownMessages.filter((m) => selected?.has(m.id));
  const canDeleteChosen =
    chosen.length > 0 &&
    chosen.every((m) => !outgoingOf(m) && (m.sender_id === user?.id || groupAdmin));

  const toggleChosen = (message: Message) => {
    setConfirmingDelete(false);
    setSelected((current) => {
      const next = new Set(current ?? []);

      if (next.has(message.id)) {
        next.delete(message.id);
      } else {
        next.add(message.id);
      }

      return next.size > 0 ? next : null;
    });
  };

  const copyChosen = async () => {
    await Clipboard.setStringAsync(chosen.map((m) => textOf(m).text).filter(Boolean).join("\n\n"));
    setSelected(null);
  };

  const deleteChosen = async () => {
    if (!confirmingDelete) {
      setConfirmingDelete(true);
      return;
    }

    setConfirmingDelete(false);
    setSelected(null);

    for (const message of chosen) {
      try {
        await withToken((t) => deleteMessage(t, chatId, message.id));
        dropMessage(message.id);
      } catch (e) {
        showError(e, "Failed to delete a message");
        return;
      }
    }
  };

  const togglePin = async (message: Message | null) => {
    setMenuFor(null);
    setChatMenu(false);

    try {
      await pinMessage(chatId, message?.id ?? null);
    } catch (e) {
      showError(e, "Failed to pin the message");
    }
  };

  const startReply = (message: Message) => {
    setMenuFor(null);
    setEditing(null);
    setReplyTo(message);
    requestFocus();
  };

  const startEdit = (message: Message) => {
    setMenuFor(null);
    setReplyTo(null);
    setEditing(message);
    setDraft(textOf(message).text);
    requestFocus();
  };

  // Back to the draft that was there before editing.
  const cancelEdit = () => {
    setEditing(null);
    setDraft(drafts[chatId] ?? "");
  };

  const removeMessage = async (message: Message) => {
    setMenuFor(null);

    try {
      await withToken((t) => deleteMessage(t, chatId, message.id));
      dropMessage(message.id);
    } catch (e) {
      showError(e, "Failed to delete the message");
    }
  };

  // Tapping your own reaction removes it; another emoji replaces it.
  const react = async (message: Message, emoji: string) => {
    setMenuFor(null);
    haptic("tick");

    const mine = message.reactions.find((r) => r.user_id === user?.id);
    const next = mine?.emoji === emoji ? null : emoji;
    const optimistic: Reaction[] = [
      ...message.reactions.filter((r) => r.user_id !== user?.id),
      ...(next && user ? [{ emoji: next, user_id: user.id }] : []),
    ];

    const setReactions = (reactions: Reaction[]) =>
      setMessages((current) =>
        current?.map((m) => (m.id === message.id ? { ...m, reactions } : m)) ?? current,
      );

    setReactions(optimistic);

    try {
      setReactions(await withToken((t) => setReaction(t, chatId, message.id, next)));
    } catch (e) {
      setReactions(message.reactions);
      showError(e, "Failed to react");
    }
  };

  const onDraftChange = (text: string) => {
    setDraft(text);

    if (!editing) {
      storeDraft(chatId, text);
    }

    // "typing…" for the other member, at most every few seconds.
    if (text.trim() && !editing && typingDue(lastTypingSent)) {
      sendTyping(chatId);
    }
  };

  // An emoji goes in at the cursor.
  const insertEmoji = (emoji: string) => {
    const at = cursor ?? draft.length;
    const next = draft.slice(0, at) + emoji + draft.slice(at);

    if (next.length <= MAX_MESSAGE_LENGTH) {
      onDraftChange(next);
      setCursor(at + emoji.length);
    }
  };

  // Groups: members matching the "@…" being typed at the cursor.
  const mentionQuery = (() => {
    if (!group || editing) {
      return null;
    }

    const match = /(^|[^\w@])@([A-Za-z0-9_.-]{0,32})$/.exec(draft.slice(0, cursor ?? draft.length));
    return match ? match[2].toLowerCase() : null;
  })();

  const suggestions =
    mentionQuery === null
      ? []
      : (members ?? [])
          .filter((m) => m.id !== user?.id && m.username.toLowerCase().startsWith(mentionQuery))
          .slice(0, 6);

  const pickMention = (username: string) => {
    const end = cursor ?? draft.length;
    const before = draft.slice(0, end).replace(/@[A-Za-z0-9_.-]*$/, `@${username} `);

    onDraftChange(before + draft.slice(end));
    setCursor(before.length);
    requestFocus();
  };

  const toggleBlocked = async () => {
    if (!chat?.user_id) {
      return;
    }

    const peer = chat.user_id;

    setChatMenu(false);

    try {
      await withToken((t) => setBlocked(t, peer, !chat.blocked_by_me));
      await reloadChats();
    } catch (e) {
      showError(e, "Something went wrong");
    }
  };

  const changeSettings = async (settings: { pinned?: boolean; muted?: boolean }) => {
    setChatMenu(false);

    try {
      await updateChatSettings(chatId, settings);
    } catch (e) {
      showError(e, "Failed to change the chat");
    }
  };

  const leave = async () => {
    setChatMenu(false);
    setShowGroupInfo(false);

    try {
      await leaveGroup(chatId);
      router.replace("/chats");
    } catch (e) {
      showError(e, room ? "Failed to leave the room" : "Failed to leave the group");
    }
  };

  // The direct chat with a group's member.
  const messageMember = async (username: string) => {
    try {
      const direct = await startChat(username);
      router.navigate({ pathname: "/chats/[chatId]", params: { chatId: direct.id } });
    } catch (e) {
      showError(e, "Failed to open the chat");
    }
  };

  const deleteChat = async (scope: "everyone" | "me") => {
    setChatMenu(false);

    try {
      await removeChat(chatId, scope);
      router.replace("/chats");
    } catch (e) {
      showError(e, "Failed to delete the chat");
    }
  };

  const openSearch = () => {
    setChatMenu(false);
    setSearching(true);
    setQuery("");
    setMatchIndex(0);
  };

  // Jumps to the n-th match (0 = newest).
  const goToMatch = (index: number) => {
    if (matches.length === 0) {
      return;
    }

    const next = Math.max(0, Math.min(matches.length - 1, index));
    setMatchIndex(next);
    showMessage(matches[next]);
  };

  // A message's actions; a message still on its way can only be sent
  // again, copied or dropped.
  const messageMenuItems = (message: Message): ActionMenuItem[] => {
    const pending = outgoingOf(message);
    const shown = textOf(message);
    const own = message.sender_id === user?.id;
    const copy: ActionMenuItem = { icon: "copy-outline", label: "Copy text", onPress: () => copyText(message) };

    if (pending) {
      return [
        ...(pending.state === "failed"
          ? [{
              icon: "refresh" as const,
              label: pending.error ? `Send again (${pending.error})` : "Send again",
              onPress: () => {
                setMenuFor(null);
                outbox.retry(message.id);
              },
            }]
          : []),
        copy,
        {
          icon: "trash-outline",
          label: "Delete",
          danger: true,
          onPress: () => {
            setMenuFor(null);
            outbox.discard(message.id);
          },
        },
      ];
    }

    const pinned = chat?.pinned_message?.id === message.id;
    const canPin = !group || groupAdmin;

    return [
      { icon: "arrow-undo-outline", label: "Reply", onPress: () => startReply(message) },
      {
        icon: "checkmark-circle-outline",
        label: "Select",
        onPress: () => {
          setMenuFor(null);
          setSelected(new Set([message.id]));
        },
      },
      ...(shown.attachments?.length
        ? [{
            icon: "download-outline" as const,
            label: shown.attachments.length > 1 ? "Save files" : isImage(shown.attachments[0].mime) ? "Save photo" : "Save file",
            onPress: () => saveAttachments(message),
          }]
        : []),
      copy,
      ...(shown.status === "ok" && (!shown.sealed || shown.sealed.opened)
        ? [{
            icon: "arrow-redo-outline" as const,
            label: "Forward",
            onPress: () => {
              setMenuFor(null);
              setForwarding([message]);
            },
          }]
        : []),
      ...(canPin
        ? [{
            icon: pinned ? ("pin" as const) : ("pin-outline" as const),
            label: pinned ? "Unpin" : "Pin",
            onPress: () => togglePin(pinned ? null : message),
          }]
        : []),
      {
        icon: "server-outline",
        label: "What the server sees",
        onPress: () => {
          setMenuFor(null);
          setServerView({ kind: "message", chatId, messageId: message.id, shown });
        },
      },
      ...(own && !shown.forwardedFrom && shown.status === "ok" && !shown.sealed && !shown.attachments?.some(isVoice)
        ? [{ icon: "create-outline" as const, label: "Edit", onPress: () => startEdit(message) }]
        : []),
      ...(own || groupAdmin
        ? [{
            icon: "trash-outline" as const,
            label: "Delete",
            confirmLabel: "Delete for everyone?",
            danger: true,
            onPress: () => removeMessage(message),
          }]
        : []),
      ...(room && !own && message.kind !== "system"
        ? [{
            icon: "flag-outline" as const,
            label: "Report",
            confirmLabel: "Report? Reports from three people whose accounts are over a week old remove it",
            danger: true,
            onPress: () => report(message),
          }]
        : []),
    ];
  };

  // Rooms: three reports remove a message (the server tells everyone) and
  // mute whoever gets them.
  const report = async (message: Message) => {
    setMenuFor(null);

    try {
      await withToken((t) => reportRoomMessage(t, chatId, message.id));
    } catch (e) {
      showError(e, "Failed to report the message");
    }
  };

  const openChatServerView = () => {
    setChatMenu(false);
    setServerView({ kind: "chat", chatId });
  };

  const copyText = async (message: Message) => {
    setMenuFor(null);
    await Clipboard.setStringAsync(textOf(message).text);
  };

  // Jumps to a quoted message (if it is loaded) and highlights it.
  const showMessage = (messageId: string) => {
    const index = rows.findIndex(
      (row) => row.type === "message" && row.message.id === messageId,
    );

    if (index < 0) {
      return;
    }

    listRef.current?.scrollToIndex({ index, animated: true, viewPosition: 0.5 });
    setHighlightedId(messageId);
    setTimeout(
      () => setHighlightedId((current) => (current === messageId ? null : current)),
      1600,
    );
  };

  // Web: Enter sends, Shift+Enter makes a new line (more in ui/keys.ts).
  const onKeyPress = (
    event: TextInputKeyPressEvent,
  ) => {
    const nativeEvent = event.nativeEvent as TextInputKeyPressEvent["nativeEvent"] & {
      shiftKey?: boolean;
      altKey?: boolean;
      ctrlKey?: boolean;
      metaKey?: boolean;
    };
    const modified = nativeEvent.shiftKey || nativeEvent.altKey || nativeEvent.ctrlKey || nativeEvent.metaKey;

    // Enter or Tab takes the first @mention suggestion.
    if (
      Platform.OS === "web" &&
      suggestions.length > 0 &&
      (nativeEvent.key === "Tab" || (nativeEvent.key === "Enter" && !nativeEvent.shiftKey))
    ) {
      event.preventDefault();
      pickMention(suggestions[0].username);
      return;
    }

    if (
      Platform.OS === "web" &&
      nativeEvent.key === "Enter" &&
      !nativeEvent.shiftKey
    ) {
      event.preventDefault();
      send();
    }

    // ↑ in an empty field edits the last message sent from here or elsewhere.
    // (Alt ↑ is the chat above, features/chats/chat-list.tsx.)
    if (Platform.OS === "web" && nativeEvent.key === "ArrowUp" && !modified && !draft && !editing && !replyTo) {
      const last = [...shownMessages]
        .reverse()
        .find((m) => m.sender_id === user?.id && !outgoingOf(m));
      const shown = last && textOf(last);

      if (last && shown && !shown.forwardedFrom && shown.status === "ok" && !shown.sealed && !shown.attachments?.some(isVoice)) {
        event.preventDefault();
        startEdit(last);
      }
    }
  };

  // Web: Esc closes one thing at a time, the one opened last (ui/keys.ts),
  // and in the end the chat.
  useEscape(wide, () => leaveScreen(() => router.replace("/chats")));
  useEscape(Boolean(replyTo || editing), () => {
    setReplyTo(null);

    if (editing) {
      cancelEdit();
    }
  });
  useEscape(selected !== null, () => setSelected(null));
  useEscape(searching, () => setSearching(false));
  useEscape(attachMenu, () => setAttachMenu(false));
  useEscape(emojiOpen, () => setEmojiOpen(false));
  useEscape(voice.active, voice.cancel);

  // Not in the list from the server (the saved list may just be old).
  if (synced && !chat) {
    return (
      <View style={styles.screen}>
        <AppHeader onBack={wide ? undefined : goBack} title="Chat" />
        <View style={styles.center}>
          <Text style={[styles.notFound, { color: colors.muted }]}>
            Chat not found.
          </Text>
          <Button
            title="Back to chats"
            variant="secondary"
            onPress={() => leaveScreen(() => router.replace("/chats"))}
          />
        </View>
      </View>
    );
  }

  // The peer's presence is only known while we are connected ourselves.
  const peerOnline = !group && status === "online" && Boolean(peerPresence?.online);
  const onlineMembers = (members ?? []).filter(
    (m) => m.id !== user?.id && presence[m.id]?.online,
  ).length;
  const statusText =
    status !== "online"
      ? status === "connecting"
        ? "connecting…"
        : "waiting for network…"
      : group
        ? `${chat?.member_count ?? 0} members${onlineMembers ? `, ${onlineMembers} online` : ""}`
        : saved
          ? "only you"
          : formatPresence(peerPresence);

  // Who is typing: in a group by name.
  const typingNames = (typingUsers[chatId] ?? []).map((id) => memberNames.get(id)).filter(Boolean);
  const typingText = !typing.has(chatId)
    ? null
    : group && typingNames.length
      ? typingNames.length === 1
        ? `@${typingNames[0]} is typing`
        : `${typingNames.length} people are typing`
      : "typing";

  const peerReadAt = chat?.peer_last_read_at ?? null;
  // What the composer's button does now (it springs in when that changes).
  const composerAction = voice.active ? "voice" : !draft.trim() && picked.length === 0 && !editing ? "record" : editing ? "save" : "send";
  const canSend =
    (Boolean(draft.trim()) || (picked.length > 0 && !editing)) && !sending && !uploading && !keyChanged;

  // Why the composer is replaced, if it is.
  const composerBlocked = chat?.blocked_by_me
    ? "byMe"
    : chat?.blocked
      ? "byThem"
      : null;

  return (
    <View ref={screenRef} style={[styles.screen, { backgroundColor: colors.bg }]}>
      <ChatWallpaper wallpaper={look.wallpaper} photo={look.photo} />
      <Reveal collapse={false} kind="fade" style={styles.dropLayer}>
        {dragging ? (
          <View pointerEvents="none" style={[styles.dropZone, { borderColor: colors.accent, backgroundColor: colors.bg }]}>
            <Ionicons name="cloud-upload-outline" size={44} color={colors.accent} />
            <Text style={[styles.dropText, { color: colors.text }]}>Drop files to send them</Text>
          </View>
        ) : null}
      </Reveal>
      <Reveal collapse={false} kind="drop" style={styles.selectLayer}>
        {selected ? (
          <View
            style={[
              styles.selectBar,
              {
                backgroundColor: colors.surface,
                borderBottomColor: colors.line,
                paddingTop: insets.top,
                height: HEADER_HEIGHT + insets.top,
              },
            ]}
          >
            <IconButton icon="close" label="Stop choosing" onPress={() => setSelected(null)} />
            <Text style={[styles.selectCount, { color: colors.text }]}>{chosen.length} selected</Text>
            <IconButton icon="copy-outline" label="Copy" onPress={copyChosen} />
            <IconButton
              icon="arrow-redo-outline"
              label="Forward"
              disabled={chosen.some((m) => outgoingOf(m) || textOf(m).status !== "ok")}
              onPress={() => setForwarding(chosen)}
            />
            {canDeleteChosen ? (
              <Swap id={confirmingDelete ? "confirm" : "delete"} step={confirmingDelete ? 1 : -1}>
                {confirmingDelete ? (
                  <PressScale scale={0.96} onPress={deleteChosen} accessibilityRole="button" style={styles.confirmDelete}>
                    <Text style={[styles.confirmDeleteText, { color: colors.danger }]}>
                      Delete {chosen.length} for everyone?
                    </Text>
                  </PressScale>
                ) : (
                  <IconButton icon="trash-outline" label="Delete" color={colors.danger} onPress={deleteChosen} />
                )}
              </Swap>
            ) : null}
          </View>
        ) : null}
      </Reveal>

      <AppHeader
        onBack={wide ? undefined : goBack}
        left={
          chat ? (
            <PressScale
              onPress={() => (group ? (room ? setShowRoomMembers(true) : setShowGroupInfo(true)) : undefined)}
              disabled={!group}
              accessibilityRole={group ? "button" : undefined}
              accessibilityLabel={group ? (room ? "Who is in the room" : "Group info") : undefined}
            >
              <ChatAvatar chat={chat} size={38} online={peerOnline} />
            </PressScale>
          ) : null
        }
        title={chat ? (chat.type === "direct" ? (chat.username ?? "…") : chatTitle(chat)) : "…"}
        titleBadge={chat?.is_developer ? <DevBadge size="md" /> : null}
        subtitle={
          typingText ? (
            <Text style={{ color: colors.accent }}>{typingText}</Text>
          ) : peerOnline ? (
            <Text style={{ color: colors.online }}>online</Text>
          ) : (
            statusText
          )
        }
        subtitleAccessory={typingText ? <TypingDots color={colors.accent} /> : null}
        subtitleKey={typingText ? "typing" : peerOnline ? "online" : undefined}
        right={
          chat ? (
            <>
              {chat.type === "direct" ? (
                <>
                  <IconButton
                    icon="videocam-outline"
                    label={`Video call @${chat.username}`}
                    size={20}
                    onPress={() => startCall(true)}
                  />
                  <IconButton icon="call-outline" label={`Call @${chat.username}`} size={20} onPress={() => startCall()} />
                </>
              ) : null}
              <IconButton icon="search" label="Search in chat" size={20} onPress={openSearch} />
              <IconButton
                icon="ellipsis-vertical"
                label="Chat menu"
                size={20}
                onPress={() => setChatMenu(true)}
              />
            </>
          ) : null
        }
      />

      <Reveal kind="drop">
        {chat?.pinned_message ? (
          <View style={[styles.pinnedBar, { backgroundColor: colors.surface, borderBottomColor: colors.line }]}>
            <PressScale scale={1} highlight={colors.hover}
              onPress={() => {
                const id = chat.pinned_message!.id;

                if (shownMessages.some((m) => m.id === id)) {
                  showMessage(id);
                } else {
                  setError("The pinned message is further up: scroll up to load it");
                }
              }}
              accessibilityRole="button"
              accessibilityLabel="Show the pinned message"
              style={[styles.pinnedText, { borderLeftColor: colors.accent }]}
            >
              <Text style={[styles.pinnedLabel, { color: colors.accent }]}>Pinned message</Text>
              <Text numberOfLines={1} style={[styles.pinnedPreview, { color: colors.textSoft }]}>
                {previewText(messagePreview(crypto.decrypt(chat.pinned_message)))}
              </Text>
            </PressScale>
            {!group || groupAdmin ? (
              <IconButton
                icon="close"
                label="Unpin"
                size={18}
                color={colors.muted}
                onPress={() => togglePin(null)}
              />
            ) : null}
          </View>
        ) : null}
      </Reveal>

      <Reveal kind="drop">
        {searching ? (
          <View style={[styles.searchBar, { backgroundColor: colors.surface, borderBottomColor: colors.line }]}>
            <View style={styles.searchRow}>
              <View style={[styles.searchBox, { backgroundColor: colors.panelAlt }]}>
                <Ionicons name="search" size={16} color={colors.muted} />
                <TextInput
                  value={query}
                  onChangeText={(text) => {
                    setQuery(text);
                    setMatchIndex(0);
                  }}
                  onSubmitEditing={() => goToMatch(matchIndex)}
                  placeholder="Search messages"
                  placeholderTextColor={colors.muted}
                  autoFocus={!TOUCH_UI}
                  returnKeyType="search"
                  style={[styles.searchInput, { color: colors.text }, noWebOutline]}
                />
              </View>
              <Text style={[styles.searchCount, { color: colors.muted }]}>
                {query.trim() ? (matches.length ? `${matchIndex + 1}/${matches.length}` : "0") : ""}
              </Text>
              <IconButton
                icon="chevron-up"
                label="Older match"
                size={18}
                disabled={matchIndex >= matches.length - 1}
                onPress={() => goToMatch(matchIndex + 1)}
              />
              <IconButton
                icon="chevron-down"
                label="Newer match"
                size={18}
                disabled={matchIndex <= 0}
                onPress={() => goToMatch(matchIndex - 1)}
              />
              <IconButton
                icon="close"
                label="Close search"
                size={18}
                onPress={() => setSearching(false)}
              />
            </View>
            <Reveal>
              {hasMore ? (
              // Messages are decrypted on this device, so only loaded ones
              // can be searched.
              <PressScale scale={0.96}
                onPress={loadOlder}
                disabled={loadingOlder}
                accessibilityRole="button"
                style={styles.searchOlder}
              >
                <Text style={[styles.searchOlderText, { color: colors.muted }]}>
                  Searching loaded messages.{" "}
                  <Text style={{ color: colors.accent }}>
                    {loadingOlder ? "Loading…" : "Load older"}
                  </Text>
                </Text>
              </PressScale>
            ) : null}
            </Reveal>
          </View>
        ) : null}
      </Reveal>

      <KeyboardAvoidingView
        style={styles.screen}
        behavior={KEYBOARD_BEHAVIOR}
      >
        {messages === null ? (
          <MessagesSkeleton />
        ) : (
          // The messages fade in as they load.
          <Appear kind="fade" ref={listWrapRef} style={styles.screen}>
            <FlatList
              ref={listRef}
              inverted
              data={rows}
              keyExtractor={(row) => row.key}
              contentContainerStyle={styles.list}
              keyboardShouldPersistTaps="handled"
              onScroll={(event) =>
                setScrolledUp(event.nativeEvent.contentOffset.y > 400)
              }
              scrollEventThrottle={100}
              // Inverted: the end is the top, the oldest loaded message.
              onEndReached={loadOlder}
              onEndReachedThreshold={0.4}
              ListFooterComponent={
                loadingOlder ? (
                  <ActivityIndicator color={colors.muted} style={styles.older} />
                ) : undefined
              }
              // Rows have different heights: get close first, then retry.
              onScrollToIndexFailed={(info) => {
                listRef.current?.scrollToOffset({
                  offset: info.averageItemLength * info.index,
                  animated: false,
                });
                setTimeout(
                  () =>
                    listRef.current?.scrollToIndex({
                      index: info.index,
                      animated: true,
                      viewPosition: 0.5,
                    }),
                  120,
                );
              }}
              // Inverted: the "header" is at the top, above the oldest.
              ListEmptyComponent={
                <View style={[styles.emptyWrap, styles.flipped]}>
                  <View style={[styles.emptyCard, { backgroundColor: colors.panel }]}>
                    <Ionicons name="hand-right-outline" size={28} color={colors.accent} />
                    <Text style={[styles.emptyTitle, { color: colors.text }]}>
                      No messages yet
                    </Text>
                    <Text style={[styles.emptyText, { color: colors.muted }]}>
                      {group
                        ? "Say hi to the group!"
                        : saved
                          ? "Keep notes, links and files here: end-to-end encrypted, on all your devices."
                          : `Say hi to @${chat?.username ?? "…"}!`}
                    </Text>
                  </View>
                </View>
              }
              renderItem={({ item }) => {
                if (item.type === "day") {
                  return (
                    <View style={styles.separator}>
                      <Text
                        style={[
                          styles.dayLabel,
                          { color: colors.muted, backgroundColor: colors.panel },
                        ]}
                      >
                        {item.label}
                      </Text>
                    </View>
                  );
                }

                if (item.type === "unread") {
                  return (
                    <View style={styles.separator}>
                      <View style={[styles.unreadLine, { backgroundColor: colors.accent }]} />
                      <Text style={[styles.unreadLabel, { color: colors.accent }]}>
                        Unread messages
                      </Text>
                      <View style={[styles.unreadLine, { backgroundColor: colors.accent }]} />
                    </View>
                  );
                }

                if (item.message.kind === "system") {
                  return (
                    <View style={styles.separator}>
                      <Text
                        style={[
                          styles.systemLabel,
                          { color: colors.muted, backgroundColor: colors.panel },
                        ]}
                      >
                        {textOf(item.message).text}
                      </Text>
                    </View>
                  );
                }

                return (
                  <Collapse
                    closing={leavingIds.has(item.message.id)}
                    onClosed={() => dropped(item.message.id)}
                  >
                    <MessageBubble
                      row={item}
                      senderName={
                        group
                          ? (memberNames.get(item.message.sender_id) ?? item.message.sender_username)
                          : undefined
                      }
                      persona={room}
                      read={
                        item.own &&
                        peerReadAt !== null &&
                        time(peerReadAt) >= time(item.message.created_at)
                      }
                      ownId={user?.id}
                      text={textOf(item.message)}
                      quoteText={
                        item.message.reply_to ? textOf(item.message.reply_to) : null
                      }
                      sending={outgoingOf(item.message)?.state}
                      highlighted={item.message.id === highlightedId}
                      onReply={() => startReply(item.message)}
                      onMenu={() => setMenuFor(item.message)}
                      onQuotePress={showMessage}
                      onReact={(emoji) => react(item.message, emoji)}
                      onError={setError}
                      onOpenPhoto={(attachment) => setViewing(attachment.id)}
                      onCall={chat?.type === "direct" ? startCall : undefined}
                      onLook={() => setShowLook(true)}
                      animateIn={
                        Boolean(outgoingOf(item.message)) || time(item.message.created_at) > openedAt - 2000
                      }
                      selected={selected && !outgoingOf(item.message) ? selected.has(item.message.id) : undefined}
                      onToggle={() => toggleChosen(item.message)}
                      letter={letters.get(item.message.id)}
                    />
                  </Collapse>
                );
              }}
            />

            <Reveal collapse={false} kind="pop" style={styles.unreadJumpPlace}>
              {unreadCount >= UNREAD_JUMP_FROM && !unreadJumped ? (
                <PressScale
                  onPress={jumpToUnread}
                  accessibilityRole="button"
                  accessibilityLabel={`To the first of ${unreadCount} unread messages`}
                  style={[
                    styles.unreadJump,
                    { backgroundColor: colors.accent, boxShadow: `0 2px 8px ${colors.shadow}` },
                  ]}
                >
                  <Ionicons name="arrow-up" size={16} color={colors.onAccent} />
                  <Text style={[styles.unreadJumpText, { color: colors.onAccent }]}>
                    {unreadCount} unread
                  </Text>
                </PressScale>
              ) : null}
            </Reveal>

            <Reveal collapse={false} kind="pop" style={styles.scrollDownPlace}>
              {scrolledUp ? (
                <IconButton
                  icon="chevron-down"
                  label="Scroll to the newest message"
                  onPress={() =>
                    listRef.current?.scrollToOffset({ offset: 0, animated: true })
                  }
                  style={[
                    styles.scrollDown,
                    {
                      backgroundColor: colors.panel,
                      borderColor: colors.line,
                      boxShadow: `0 2px 8px ${colors.shadow}`,
                    },
                  ]}
                />
              ) : null}
            </Reveal>
          </Appear>
        )}

        <Reveal>
          {group && membersTrouble && membersTrouble.kind !== "unsigned" ? (
            <Text style={[styles.notice, { color: colors.danger }]}>
              {membersTrouble.kind === "broken"
                ? "This group's list of members does not check out: see the group's info."
                : `${membersTrouble.usernames.map((u) => `@${u}`).join(", ")} ${membersTrouble.usernames.length === 1 ? "is" : "are"} listed here, but no admin added them.`}
            </Text>
          ) : null}
        </Reveal>

        <Reveal>
          {chat && !crypto.canEncrypt && !composerBlocked ? (
            <Text style={[styles.notice, { color: group && isGroupDistrusted(chat.id) ? colors.danger : colors.muted }]}>
              {group
                ? isGroupDistrusted(chat.id)
                  ? "The group's key came from someone whose security key has changed. Compare safety codes in the group's info."
                  : "Loading the group's key…"
                : `@${chat.username} has not set up end-to-end encryption yet. You can write once they open the updated Ostrich.`}
            </Text>
          ) : null}
        </Reveal>

        <Reveal>
          {chat && keyChanged ? (
            <PressScale scale={0.98}
              onPress={() => setShowSafetyCode(true)}
              accessibilityRole="button"
              style={[styles.keyWarning, { backgroundColor: colors.panel }]}
            >
              <Ionicons name="warning-outline" size={18} color={colors.danger} />
              <Text style={[styles.keyWarningText, { color: colors.text }]}>
                The security key of @{chat.username} has changed.{" "}
                <Text style={{ color: colors.accent }}>Compare the safety code</Text>
              </Text>
            </PressScale>
          ) : null}
        </Reveal>

        <Reveal>
          {error ? (
            <PressScale scale={0.98}
              onPress={() => setError(null)}
              accessibilityRole="button"
              accessibilityHint="Dismisses the error"
              style={styles.errorRow}
            >
              <Text style={[styles.errorText, { color: colors.danger }]}>{error}</Text>
              <Ionicons name="close" size={16} color={colors.danger} />
            </PressScale>
          ) : null}
        </Reveal>

        <Swap id={chat && composerBlocked ? "blocked" : "composer"}>
          {chat && composerBlocked ? (
            <View
              style={[
                styles.composer,
                styles.blockedBar,
                {
                  paddingBottom: (keyboardShown ? 0 : insets.bottom) + 10,
                  backgroundColor: colors.surface,
                  borderTopColor: colors.line,
                },
              ]}
            >
              <Text style={[styles.blockedText, { color: colors.muted }]}>
                {composerBlocked === "byMe"
                  ? `You blocked @${chat.username}`
                  : `You can't message @${chat.username}`}
              </Text>
              <Reveal>
                {composerBlocked === "byMe" ? (
                <Button title="Unblock" variant="secondary" onPress={toggleBlocked} />
              ) : null}
              </Reveal>
            </View>
          ) : (
            <View
              style={[
                styles.composer,
                {
                  paddingBottom: (keyboardShown ? 0 : insets.bottom) + 10,
                  backgroundColor: colors.surface,
                  borderTopColor: colors.line,
                },
              ]}
            >
              <Reveal>
                {suggestions.length > 0 ? (
                  <View style={[styles.suggestions, { borderBottomColor: colors.line }]}>
                    {suggestions.map((member) => (
                      <Pressable
                        key={member.id}
                        onPress={() => pickMention(member.username)}
                        accessibilityRole="button"
                        accessibilityLabel={`Mention @${member.username}`}
                        style={({ hovered, pressed }) => [
                          styles.suggestion,
                          (hovered || pressed) && { backgroundColor: colors.hover },
                        ]}
                      >
                        <Avatar name={member.username} avatarId={member.avatar_id} size={26} />
                        <Text style={[styles.suggestionName, { color: colors.text }]}>@{member.username}</Text>
                      </Pressable>
                    ))}
                  </View>
                ) : null}
              </Reveal>

              <Reveal>
                {editing ? (
                  <View style={styles.replyBar}>
                    <Ionicons name="create-outline" size={18} color={colors.accent} />
                    <View style={[styles.replyBarText, { borderLeftColor: colors.accent }]}>
                      <Text style={[styles.replyBarName, { color: colors.accent }]}>
                        Edit message
                      </Text>
                      <Text numberOfLines={1} style={[styles.replyBarContent, { color: colors.muted }]}>
                        {previewText(messagePreview(textOf(editing)))}
                      </Text>
                    </View>
                    <IconButton
                      icon="close"
                      label="Cancel editing"
                      size={18}
                      color={colors.muted}
                      onPress={cancelEdit}
                    />
                  </View>
                ) : null}
              </Reveal>

              <Reveal>
                {sealing && !editing ? (
                  <View style={styles.replyBar}>
                    <Ionicons name={sealing.surprise ? "gift" : "lock-closed"} size={18} color={colors.accent} />
                    <PressScale scale={0.98}
                      onPress={() => setShowSeal(true)}
                      accessibilityRole="button"
                      accessibilityLabel="Change when the letter opens"
                      style={[styles.replyBarText, { borderLeftColor: colors.accent }]}
                    >
                      <Text numberOfLines={1} style={[styles.replyBarName, { color: colors.accent }]}>
                        {sealing.surprise ? "Surprise letter" : "Sealed letter"}
                      </Text>
                      <Text numberOfLines={1} style={[styles.replyBarContent, { color: colors.muted }]}>
                        Opens {formatOpening(sealing.opensAt)}
                      </Text>
                    </PressScale>
                    <IconButton
                      icon="close"
                      label="Send without sealing"
                      size={18}
                      color={colors.muted}
                      onPress={() => setSealing(null)}
                    />
                  </View>
                ) : null}
              </Reveal>

              <Reveal>
                {replyTo ? (
                  <View style={styles.replyBar}>
                    <Ionicons name="arrow-undo" size={18} color={colors.accent} />
                    <View style={[styles.replyBarText, { borderLeftColor: colors.accent }]}>
                      <View style={styles.replyBarNameRow}>
                        <Text numberOfLines={1} style={[styles.replyBarName, { color: colors.accent }]}>
                          Reply to{" "}
                          {replyTo.sender_id === user?.id ? "yourself" : replyTo.sender_username}
                        </Text>
                        {(replyTo.sender_id === user?.id
                          ? user?.is_developer
                          : chat?.is_developer) ? <DevBadge /> : null}
                      </View>
                      <Text numberOfLines={1} style={[styles.replyBarContent, { color: colors.muted }]}>
                        {previewText(messagePreview(textOf(replyTo)))}
                      </Text>
                    </View>
                    <IconButton
                      icon="close"
                      label="Cancel reply"
                      size={18}
                      color={colors.muted}
                      onPress={() => setReplyTo(null)}
                    />
                  </View>
                ) : null}
              </Reveal>

              <Reveal>
                {linkPreview.preview ? (
                  <View style={styles.replyBar}>
                    <Ionicons name="link" size={18} color={colors.accent} />
                    <View style={[styles.replyBarText, { borderLeftColor: colors.accent }]}>
                      <Text numberOfLines={1} style={[styles.replyBarName, { color: colors.accent }]}>
                        {linkPreview.preview.meta.site ?? linkPreview.preview.meta.title}
                      </Text>
                      <Text numberOfLines={1} style={[styles.replyBarContent, { color: colors.muted }]}>
                        {linkPreview.preview.meta.title}
                      </Text>
                    </View>
                    <IconButton
                      icon="close"
                      label="Send without the link preview"
                      size={18}
                      color={colors.muted}
                      onPress={linkPreview.dismiss}
                    />
                  </View>
                ) : null}
              </Reveal>

              <Reveal>
                {picked.length > 0 ? (
                  <View style={styles.pickedBar}>
                    {picked.map((file, i) => (
                      <View key={i} style={[styles.picked, { backgroundColor: colors.panelAlt }]}>
                        {file.previewUri ? (
                          <Image source={{ uri: file.previewUri }} style={styles.pickedThumb} contentFit="cover" />
                        ) : (
                          <Ionicons name="document-outline" size={20} color={colors.muted} />
                        )}
                        <View style={styles.pickedText}>
                          <Text numberOfLines={1} style={[styles.pickedName, { color: colors.text }]}>
                            {file.name}
                          </Text>
                          <Text style={[styles.pickedSize, { color: colors.muted }]}>
                            {uploading
                              ? uploadProgress === null
                                ? "Uploading…"
                                : `Uploading… ${Math.round(uploadProgress * 100)}%`
                              : formatSize(file.bytes.length)}
                          </Text>
                        </View>
                        <IconButton
                          icon="close"
                          label={`Remove ${file.name}`}
                          size={16}
                          color={colors.muted}
                          disabled={uploading}
                          onPress={() => setPicked((current) => current.filter((_, j) => j !== i))}
                        />
                      </View>
                    ))}
                  </View>
                ) : null}
              </Reveal>

              <Reveal>
                {emojiOpen ? (
                  <View style={styles.emojiPanel}>
                    <EmojiPicker onPick={insertEmoji} />
                  </View>
                ) : null}
              </Reveal>

              <View style={styles.composerRow}>
                {voice.active ? (
                  <RecordingBar voice={voice} />
                ) : (
                  <>
                    <IconButton
                      icon={emojiOpen ? "happy" : "happy-outline"}
                      label="Emoji"
                      size={22}
                      color={emojiOpen ? colors.accent : colors.muted}
                      onPress={() => setEmojiOpen((open) => !open)}
                    />
                    <Reveal kind="pop" collapse={false}>
                      {editing ? null : (
                      <IconButton
                        icon="attach"
                        label="Attach a photo or file"
                        size={22}
                        color={colors.muted}
                        disabled={uploading || picked.length >= MAX_ATTACHMENTS}
                        onPress={() => setAttachMenu(true)}
                      />
                    )}
                    </Reveal>
                    {/* Back after a recording: it fades in. */}
                    <Appear kind="fade" style={[styles.inputBox, { backgroundColor: colors.panelAlt }]}>
                      <TextInput
                        ref={inputRef}
                        value={draft}
                        onChangeText={onDraftChange}
                        onKeyPress={onKeyPress}
                        onSelectionChange={(event) => setCursor(event.nativeEvent.selection.end)}
                        placeholder="Message"
                        placeholderTextColor={colors.muted}
                        multiline
                        // One row on web (textarea defaults to two); grows while typing.
                        numberOfLines={1}
                        maxLength={MAX_MESSAGE_LENGTH}
                        autoFocus={!TOUCH_UI}
                        onContentSizeChange={(event) =>
                          setInputHeight(
                            Math.min(
                              INPUT_MAX_HEIGHT,
                              Math.max(
                                INPUT_MIN_HEIGHT,
                                event.nativeEvent.contentSize.height,
                              ),
                            ),
                          )
                        }
                        style={[
                          styles.input,
                          { color: colors.text, height: inputHeight },
                          noWebOutline,
                        ]}
                      />
                    </Appear>
                  </>
                )}

                {/* The button turns into another as the draft changes. */}
                <Appear kind="grow" key={composerAction}>
                  {voice.active ? (
                    <IconButton
                      icon="arrow-up"
                      label="Send the voice message"
                      filled
                      size={22}
                      onPress={voice.finish}
                      disabled={uploading}
                    />
                  ) : !draft.trim() && picked.length === 0 && !editing ? (
                    <RecordButton voice={voice} disabled={sending || uploading || keyChanged} />
                  ) : (
                    <IconButton
                      icon={editing ? "checkmark" : "arrow-up"}
                      label={editing ? "Save" : "Send"}
                      filled
                      size={22}
                      onPress={() => send()}
                      disabled={!canSend}
                    />
                  )}
                </Appear>
              </View>
            </View>
          )}
        </Swap>
      </KeyboardAvoidingView>

      {/* Plain overlays rather than Modals: on web a Modal hands the focus
          back to the message when it closes, away from the input. */}
      <Overlay>
        {menuFor ? (
        <ActionMenu
          title={previewText(messagePreview(textOf(menuFor)))}
          onClose={() => setMenuFor(null)}
          header={
            outgoingOf(menuFor) ? undefined : (
            <View style={styles.reactionPicker}>
              {REACTIONS.map((emoji) => {
                const mine = menuFor.reactions.some(
                  (r) => r.user_id === user?.id && r.emoji === emoji,
                );

                return (
                  <Pressable
                    key={emoji}
                    onPress={() => react(menuFor, emoji)}
                    accessibilityRole="button"
                    accessibilityLabel={`React ${emoji}`}
                    style={({ hovered, pressed }) => [
                      styles.reactionOption,
                      (mine || hovered || pressed) && { backgroundColor: colors.accentSoft },
                    ]}
                  >
                    <Text style={styles.reactionOptionText}>{emoji}</Text>
                  </Pressable>
                );
              })}
              <Pressable
                onPress={() => {
                  setReactingTo(menuFor);
                  setMenuFor(null);
                }}
                accessibilityRole="button"
                accessibilityLabel="Another emoji"
                style={({ hovered, pressed }) => [
                  styles.reactionOption,
                  (hovered || pressed) && { backgroundColor: colors.accentSoft },
                ]}
              >
                <Ionicons name="add" size={22} color={colors.textSoft} />
              </Pressable>
            </View>
            )
          }
          items={messageMenuItems(menuFor)}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {viewing && photos.some((p) => p.id === viewing) ? (
        <PhotoViewer
          photos={photos}
          start={photos.findIndex((p) => p.id === viewing)}
          onClose={closeViewer}
          onError={setError}
        />
      ) : null}
      </Overlay>

      <Reveal collapse={false} kind="fade" style={styles.layer}>
        {reactingTo ? (
          <Pressable style={styles.overlay} onPress={() => setReactingTo(null)} accessibilityLabel="Close">
            <Reveal appear collapse={false} kind="pop" style={styles.overlayCard}>
              <Pressable onPress={() => {}}>
                <EmojiPicker
                  onPick={(emoji) => {
                    const message = reactingTo;
                    setReactingTo(null);
                    react(message, emoji);
                  }}
                />
              </Pressable>
            </Reveal>
          </Pressable>
        ) : null}
      </Reveal>

      <Overlay>
        {attachMenu ? (
        <ActionMenu
          title="Attach"
          onClose={() => setAttachMenu(false)}
          items={[
            { icon: "image-outline", label: "Photo", onPress: () => attach("photo") },
            { icon: "document-outline", label: "File (up to 25 MB)", onPress: () => attach("file") },
            {
              icon: "mail-outline",
              label: "Seal as a letter to the future",
              onPress: () => {
                setAttachMenu(false);
                setShowSeal(true);
              },
            },
          ]}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {forwarding ? (
        <ForwardPicker onPick={(target) => forward(forwarding, target)} onClose={() => setForwarding(null)} />
      ) : null}
      </Overlay>

      <Overlay>
        {chatMenu && chat && room ? (
        <ActionMenu
          title={`${chatTitle(chat)} · you are ${chat.self_username ?? "…"}`}
          onClose={() => setChatMenu(false)}
          items={[
            {
              icon: "people-outline",
              label: "Who is in the room",
              onPress: () => {
                setChatMenu(false);
                setShowRoomMembers(true);
              },
            },
            { icon: "search", label: "Search in chat", onPress: openSearch },
            { icon: "color-palette-outline", label: "Wallpaper & color", onPress: () => setShowLook(true) },
            { icon: "server-outline", label: "What the server sees", onPress: openChatServerView },
            {
              icon: chat.pinned ? "pin" : "pin-outline",
              label: chat.pinned ? "Unpin" : "Pin to top",
              onPress: () => changeSettings({ pinned: !chat.pinned }),
            },
            {
              icon: chat.muted ? "notifications-outline" : "notifications-off-outline",
              label: chat.muted ? "Unmute mentions" : "Mute mentions",
              onPress: () => changeSettings({ muted: !chat.muted }),
            },
            {
              icon: "exit-outline",
              label: "Leave room",
              confirmLabel: "Leave? What you wrote stays",
              danger: true,
              onPress: leave,
            },
          ]}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {showRoomMembers && chat && room ? (
        <ActionMenu
          title={`${chat.member_count} of ${MAX_GROUP_MEMBERS} in ${chatTitle(chat)}`}
          onClose={() => setShowRoomMembers(false)}
          items={(members ?? []).map((member) => ({
            icon: "person-outline" as const,
            label: `${member.username} #${personaTag(member.id)}${member.id === user?.id ? " (you)" : ""}`,
            onPress: () => setShowRoomMembers(false),
          }))}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {chatMenu && chat && group && !room ? (
        <ActionMenu
          title={chatTitle(chat)}
          onClose={() => setChatMenu(false)}
          items={[
            {
              icon: "people-outline",
              label: "Group info",
              onPress: () => {
                setChatMenu(false);
                setShowGroupInfo(true);
              },
            },
            { icon: "search", label: "Search in chat", onPress: openSearch },
            { icon: "color-palette-outline", label: "Wallpaper & color", onPress: () => setShowLook(true) },
            { icon: "server-outline", label: "What the server sees", onPress: openChatServerView },
            ...(chat.pinned_message && groupAdmin
              ? [{ icon: "pin-outline" as const, label: "Unpin message", onPress: () => togglePin(null) }]
              : []),
            {
              icon: chat.pinned ? "pin" : "pin-outline",
              label: chat.pinned ? "Unpin" : "Pin to top",
              onPress: () => changeSettings({ pinned: !chat.pinned }),
            },
            {
              icon: chat.muted ? "notifications-outline" : "notifications-off-outline",
              label: chat.muted ? "Unmute" : "Mute",
              onPress: () => changeSettings({ muted: !chat.muted }),
            },
            {
              icon: "eye-off-outline",
              label: "Clear history for me",
              confirmLabel: "Clear? The others keep the messages",
              danger: true,
              onPress: () => deleteChat("me"),
            },
            {
              icon: "exit-outline",
              label: "Leave group",
              confirmLabel: "Leave the group?",
              danger: true,
              onPress: leave,
            },
            ...(chat.role === "owner"
              ? [{
                  icon: "trash-outline" as const,
                  label: "Delete group",
                  confirmLabel: "Delete the group for everyone?",
                  danger: true,
                  onPress: () => deleteChat("everyone"),
                }]
              : []),
          ]}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {showGroupInfo && chat && group && !room ? (
        <GroupInfo
          chat={chat}
          members={members}
          onChanged={() => {
            loadMembers();
            reloadChats();
          }}
          onLeave={leave}
          onDelete={() => {
            setShowGroupInfo(false);
            deleteChat("everyone");
          }}
          onMessage={(username) => {
            setShowGroupInfo(false);
            messageMember(username);
          }}
          onClose={() => setShowGroupInfo(false)}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {chatMenu && chat && saved ? (
        <ActionMenu
          title={chatTitle(chat)}
          onClose={() => setChatMenu(false)}
          items={[
            { icon: "search", label: "Search in chat", onPress: openSearch },
            { icon: "color-palette-outline", label: "Wallpaper & color", onPress: () => setShowLook(true) },
            { icon: "server-outline", label: "What the server sees", onPress: openChatServerView },
            ...(chat.pinned_message
              ? [{ icon: "pin-outline" as const, label: "Unpin message", onPress: () => togglePin(null) }]
              : []),
            {
              icon: chat.pinned ? "pin" : "pin-outline",
              label: chat.pinned ? "Unpin" : "Pin to top",
              onPress: () => changeSettings({ pinned: !chat.pinned }),
            },
            {
              icon: "trash-outline",
              label: "Delete Saved messages",
              confirmLabel: "Delete all saved messages?",
              danger: true,
              onPress: () => deleteChat("everyone"),
            },
          ]}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {chatMenu && chat && chat.type === "direct" ? (
        <ActionMenu
          title={`@${chat.username}`}
          onClose={() => setChatMenu(false)}
          items={[
            { icon: "search", label: "Search in chat", onPress: openSearch },
            { icon: "color-palette-outline", label: "Wallpaper & color", onPress: () => setShowLook(true) },
            { icon: "server-outline", label: "What the server sees", onPress: openChatServerView },
            ...(chat.pinned_message
              ? [{ icon: "pin-outline" as const, label: "Unpin message", onPress: () => togglePin(null) }]
              : []),
            ...(crypto.safetyCode
              ? [
                  {
                    icon: "shield-checkmark-outline" as const,
                    label: "Safety code",
                    onPress: () => {
                      setChatMenu(false);
                      setShowSafetyCode(true);
                    },
                  },
                ]
              : []),
            {
              icon: chat.pinned ? "pin" : "pin-outline",
              label: chat.pinned ? "Unpin" : "Pin to top",
              onPress: () => changeSettings({ pinned: !chat.pinned }),
            },
            {
              icon: chat.muted ? "notifications-outline" : "notifications-off-outline",
              label: chat.muted ? "Unmute" : "Mute",
              onPress: () => changeSettings({ muted: !chat.muted }),
            },
            {
              icon: "ban-outline",
              label: chat.blocked_by_me ? `Unblock @${chat.username}` : `Block @${chat.username}`,
              ...(chat.blocked_by_me ? {} : { confirmLabel: "Block? They won't be able to message you" }),
              danger: !chat.blocked_by_me,
              onPress: toggleBlocked,
            },
            {
              icon: "eye-off-outline",
              label: "Clear history for me",
              confirmLabel: `Clear? @${chat.username} keeps the messages`,
              danger: true,
              onPress: () => deleteChat("me"),
            },
            {
              icon: "trash-outline",
              label: "Delete for both",
              confirmLabel: "Delete the chat for both of you?",
              danger: true,
              onPress: () => deleteChat("everyone"),
            },
          ]}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {showLook && chat ? (
        <ChatLookSheet
          chatId={chatId}
          everyoneLabel={group ? "For everyone" : "For both"}
          share={saved || (group && !groupAdmin) ? undefined : shareLook}
          onClose={() => setShowLook(false)}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {serverView ? <ServerView target={serverView} room={room} onClose={() => setServerView(null)} /> : null}
      </Overlay>

      <Overlay>
        {showSeal ? (
        <SealSheet
          initial={sealing}
          onSeal={(chosen) => {
            setSealing(chosen);
            setShowSeal(false);
            inputRef.current?.focus();
          }}
          onClose={() => setShowSeal(false)}
        />
      ) : null}
      </Overlay>

      <Overlay>
        {showSafetyCode && chat && crypto.safetyCode ? (
        <SafetyCode
          username={chat.username ?? ""}
          code={crypto.safetyCode}
          keyChanged={keyChanged}
          onConfirm={confirmPeerKey}
          onClose={() => setShowSafetyCode(false)}
        />
      ) : null}
      </Overlay>
    </View>
  );
}

const styles = StyleSheet.create({
  screen: {
    flex: 1,
  },

  center: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    gap: 16,
    padding: 24,
  },

  notFound: {
    fontSize: 16,
  },

  list: {
    width: "100%",
    maxWidth: 820,
    alignSelf: "center",
    paddingHorizontal: 12,
    paddingVertical: 12,
    flexGrow: 1,
  },

  // The empty component of an inverted list is drawn upside down.
  // Upright again inside the inverted list, which Android turns over both
  // ways (scale -1) and the others upside down only (scaleY -1).
  flipped: {
    transform: Platform.OS === "android" ? [{ scale: -1 }] : [{ scaleY: -1 }],
  },

  emptyWrap: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    paddingVertical: 40,
  },

  emptyCard: {
    alignItems: "center",
    gap: 6,
    paddingHorizontal: 28,
    paddingVertical: 22,
    borderRadius: radius.card,
  },

  emptyTitle: {
    fontSize: 16,
    fontWeight: "700",
  },

  emptyText: {
    fontSize: 14,
    textAlign: "center",
    maxWidth: 300,
  },

  separator: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: 10,
    marginTop: 14,
    marginBottom: 4,
  },

  dayLabel: {
    fontSize: 12,
    fontWeight: "600",
    paddingHorizontal: 12,
    paddingVertical: 4,
    borderRadius: radius.pill,
    overflow: "hidden",
  },

  suggestions: {
    paddingBottom: 6,
    marginBottom: 6,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },

  suggestion: {
    flexDirection: "row",
    alignItems: "center",
    gap: 10,
    paddingHorizontal: 8,
    paddingVertical: 6,
    borderRadius: radius.input,
  },

  suggestionName: {
    fontSize: 15,
  },

  systemLabel: {
    fontSize: 12,
    paddingHorizontal: 12,
    paddingVertical: 4,
    borderRadius: radius.pill,
    overflow: "hidden",
    textAlign: "center",
    maxWidth: "90%",
  },

  unreadLine: {
    flex: 1,
    height: StyleSheet.hairlineWidth * 2,
    opacity: 0.5,
  },

  unreadLabel: {
    fontSize: 12,
    fontWeight: "700",
  },

  pickedBar: {
    width: "100%",
    maxWidth: 820,
    alignSelf: "center",
    flexDirection: "row",
    flexWrap: "wrap",
    gap: 6,
    paddingBottom: 8,
  },

  picked: {
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    paddingLeft: 6,
    borderRadius: 12,
    maxWidth: 240,
  },

  pickedThumb: {
    width: 36,
    height: 36,
    borderRadius: 8,
  },

  pickedText: {
    flexShrink: 1,
    paddingVertical: 4,
  },

  pickedName: {
    fontSize: 13,
    fontWeight: "600",
  },

  pickedSize: {
    fontSize: 11,
  },

  pinnedBar: {
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    paddingHorizontal: 12,
    paddingVertical: 6,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },

  pinnedText: {
    flex: 1,
    borderLeftWidth: 2,
    paddingLeft: 8,
  },

  pinnedLabel: {
    fontSize: 12,
    fontWeight: "700",
  },

  pinnedPreview: {
    fontSize: 13,
  },

  searchBar: {
    paddingHorizontal: 10,
    paddingVertical: 8,
    borderBottomWidth: StyleSheet.hairlineWidth,
    gap: 6,
  },

  searchRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 2,
  },

  searchBox: {
    flex: 1,
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    height: 38,
    borderRadius: radius.input,
    paddingHorizontal: 12,
    marginRight: 6,
  },

  searchInput: {
    flex: 1,
    height: "100%",
    fontSize: 15,
  },

  searchCount: {
    minWidth: 36,
    textAlign: "center",
    fontSize: 13,
    fontVariant: ["tabular-nums"],
  },

  searchOlder: {
    paddingHorizontal: 4,
  },

  searchOlderText: {
    fontSize: 13,
  },

  older: {
    paddingVertical: 14,
  },

  blockedBar: {
    alignItems: "center",
    gap: 10,
  },

  blockedText: {
    fontSize: 14,
  },

  dropLayer: {
    ...StyleSheet.absoluteFill,
    zIndex: 30,
  },

  dropZone: {
    position: "absolute",
    top: 8,
    right: 8,
    bottom: 8,
    left: 8,
    zIndex: 30,
    borderWidth: 2,
    borderStyle: "dashed",
    borderRadius: radius.card,
    alignItems: "center",
    justifyContent: "center",
    gap: 10,
    opacity: 0.94,
  },

  dropText: {
    fontSize: 17,
    fontWeight: "600",
  },

  emojiPanel: {
    alignItems: "flex-start",
    marginBottom: 8,
  },

  layer: {
    ...StyleSheet.absoluteFill,
    zIndex: 10,
  },

  overlay: {
    position: "absolute",
    top: 0,
    right: 0,
    bottom: 0,
    left: 0,
    zIndex: 10,
    alignItems: "center",
    justifyContent: "center",
    padding: 24,
    backgroundColor: "rgba(0, 0, 0, 0.45)",
  },

  overlayCard: {
    width: "100%",
    maxWidth: 380,
  },

  reactionPicker: {
    flexDirection: "row",
    flexWrap: "wrap",
    justifyContent: "center",
    gap: 2,
    paddingHorizontal: 10,
    paddingBottom: 6,
  },

  reactionOption: {
    width: 38,
    height: 38,
    borderRadius: 19,
    alignItems: "center",
    justifyContent: "center",
  },

  reactionOptionText: {
    fontSize: 22,
  },

  replyBar: {
    width: "100%",
    maxWidth: 820,
    alignSelf: "center",
    flexDirection: "row",
    alignItems: "center",
    gap: 10,
    paddingHorizontal: 6,
    paddingBottom: 8,
  },

  replyBarText: {
    flex: 1,
    borderLeftWidth: 2,
    paddingLeft: 8,
  },

  replyBarNameRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 5,
  },

  replyBarName: {
    flexShrink: 1,
    fontSize: 13,
    fontWeight: "700",
  },

  replyBarContent: {
    fontSize: 13,
  },

  selectLayer: {
    position: "absolute",
    top: 0,
    left: 0,
    right: 0,
    zIndex: 5,
  },

  selectBar: {
    flexDirection: "row",
    alignItems: "center",
    gap: 4,
    paddingHorizontal: 8,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },

  selectCount: {
    flex: 1,
    fontSize: 17,
    fontWeight: "700",
  },

  confirmDelete: {
    paddingHorizontal: 10,
    paddingVertical: 8,
  },

  confirmDeleteText: {
    fontSize: 14,
    fontWeight: "700",
  },

  unreadJumpPlace: {
    position: "absolute",
    alignSelf: "center",
    top: 12,
  },

  unreadJump: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    paddingHorizontal: 14,
    paddingVertical: 8,
    borderRadius: radius.pill,
  },

  unreadJumpText: {
    fontSize: 14,
    fontWeight: "700",
  },

  scrollDownPlace: {
    position: "absolute",
    right: 16,
    bottom: 12,
  },

  scrollDown: {
    borderWidth: StyleSheet.hairlineWidth,
  },

  notice: {
    textAlign: "center",
    fontSize: 13,
    paddingHorizontal: 16,
    paddingVertical: 6,
  },

  keyWarning: {
    flexDirection: "row",
    alignItems: "center",
    gap: 10,
    marginHorizontal: 12,
    marginBottom: 6,
    paddingHorizontal: 12,
    paddingVertical: 10,
    borderRadius: radius.card,
  },

  keyWarningText: {
    flex: 1,
    fontSize: 13,
    lineHeight: 18,
  },

  errorRow: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: 6,
    paddingHorizontal: 16,
    paddingVertical: 6,
  },

  errorText: {
    flexShrink: 1,
    textAlign: "center",
    fontSize: 13,
  },

  composer: {
    paddingHorizontal: 10,
    paddingTop: 10,
    borderTopWidth: StyleSheet.hairlineWidth,
  },

  composerRow: {
    width: "100%",
    maxWidth: 820,
    alignSelf: "center",
    flexDirection: "row",
    alignItems: "flex-end",
    gap: 8,
  },

  inputBox: {
    flex: 1,
    minHeight: 42,
    borderRadius: 21,
    paddingHorizontal: 16,
    paddingVertical: 10,
    justifyContent: "center",
  },

  input: {
    fontSize: 16,
    lineHeight: 22,
    padding: 0,
    // Android adds its own vertical padding to multiline inputs.
    textAlignVertical: "center",
  },
});
