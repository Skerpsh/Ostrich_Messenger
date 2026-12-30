import { useEffect, useState } from "react";
import { Text } from "react-native";
import { useAuth, useCurrentUser } from "@/features/auth/auth";
import { useAppTheme } from "@/ui/theme";
import { getNestsEnabled, setPrivacy } from "@/api/api";
import { mainServerOnly, mirrorsSupported, setMainServerOnly } from "@/features/chat/attachments";
import { Divider, Section, styles, ToggleRow } from "./ui";
import Reveal from "@/ui/reveal";

export function PrivacySection() {
  const { withToken, updateUser } = useAuth();
  const user = useCurrentUser();
  const [error, setError] = useState<string | null>(null);
  const { colors } = useAppTheme();
  // Shown only where the server shares downloads with volunteer nests.
  const [nests, setNests] = useState(false);
  const [mainOnly, setMainOnly] = useState(false);

  useEffect(() => {
    if (!mirrorsSupported) {
      return;
    }

    let live = true;

    Promise.all([getNestsEnabled(), mainServerOnly()]).then(([enabled, only]) => {
      if (live) {
        setNests(enabled);
        setMainOnly(only);
      }
    });

    return () => {
      live = false;
    };
  }, []);

  if (!user) {
    return null;
  }

  const change = async (privacy: { show_presence?: boolean; read_receipts?: boolean }) => {
    setError(null);
    // Show the change right away.
    await updateUser({ ...user, ...privacy });

    try {
      await updateUser(await withToken((token) => setPrivacy(token, privacy)));
    } catch (e) {
      await updateUser(user);
      setError(e instanceof Error ? e.message : "Failed to save");
    }
  };

  return (
    <Section title="Privacy">
      <ToggleRow
        icon="radio-button-on-outline"
        label="Show when I'm online"
        hint="Off: nobody sees your online status or when you were last seen."
        value={user.show_presence}
        onChange={(value) => change({ show_presence: value })}
      />
      <Divider />
      <ToggleRow
        icon="checkmark-done-outline"
        label="Read receipts"
        hint="Off: others don't see when you've read their messages, and you don't see theirs."
        value={user.read_receipts}
        onChange={(value) => change({ read_receipts: value })}
      />
      {nests ? (
        <>
          <Divider />
          <ToggleRow
            icon="server-outline"
            label="Use only the main server"
            hint="Off: files may download from volunteer servers that keep encrypted copies. They can't read or change them, but they see your IP address. On: files come only from the main server."
            value={mainOnly}
            onChange={(value) => {
              setMainOnly(value);
              setMainServerOnly(value).catch(() => setMainOnly(!value));
            }}
          />
        </>
      ) : null}
      <Reveal>
        {error ? (
        <Text style={[styles.formMessage, styles.inset, { color: colors.danger }]}>{error}</Text>
      ) : null}
      </Reveal>
    </Section>
  );
}
