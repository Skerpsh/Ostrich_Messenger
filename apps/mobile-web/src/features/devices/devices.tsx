import { useEffect, useState } from "react";
import Ionicons from "@expo/vector-icons/Ionicons";
import { ActivityIndicator, Text, View } from "react-native";
import Button from "@/ui/button";
import type { IconName } from "@/ui/icon-button";
import Reveal, { Swap } from "@/ui/reveal";
import { useAuth } from "@/features/auth/auth";
import { useAppTheme } from "@/ui/theme";
import { endSession, getSessions, type Session } from "@/api/api";
import { changeFake, fakeSessions } from "@/features/lock/duress";
import { inDuress } from "@/features/lock/lock";
import { formatChatDate, formatDate } from "@/ui/format";
import { LinkDeviceRow } from "./link-device";
import { Divider, Section, styles } from "@/features/settings/ui";

const CLIENT_NAMES: Record<string, { name: string; icon: IconName }> = {
  web: { name: "Web browser", icon: "globe-outline" },
  ios: { name: "iPhone / iPad", icon: "phone-portrait-outline" },
  android: { name: "Android", icon: "phone-portrait-outline" },
  macos: { name: "Mac", icon: "laptop-outline" },
  windows: { name: "Windows", icon: "laptop-outline" },
  // The native desktop app (Windows and Linux).
  desktop: { name: "Desktop app", icon: "desktop-outline" },
  cli: { name: "Terminal (CLI)", icon: "terminal-outline" },
};

const clientName = (client: string) => CLIENT_NAMES[client]?.name ?? "an unknown app";

export function DevicesSection() {
  const { withToken } = useAuth();
  const { colors } = useAppTheme();
  const [sessions, setSessions] = useState<Session[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  // Bumped to load the list again.
  const [version, setVersion] = useState(0);

  useEffect(() => {
    let current = true;

    withToken(getSessions).then(
      // Opened with the duress PIN: this device, and made-up others.
      (loaded) => current && setSessions(inDuress() ? fakeSessions(loaded) : loaded),
      (e) =>
        current && setError(e instanceof Error ? e.message : "Failed to load devices"),
    );

    return () => {
      current = false;
    };
  }, [withToken, version]);

  const end = async (session: Session) => {
    try {
      if (inDuress()) {
        await changeFake((fake) => ({ ...fake, devices: fake.devices.filter((device) => device.id !== session.id) }));
      } else {
        await withToken((token) => endSession(token, session.id));
      }

      setVersion((v) => v + 1);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to log out the device");
    }
  };

  return (
    <Section title="Devices">
      <LinkDeviceRow clientName={clientName} onLinked={() => setVersion((v) => v + 1)} />
      <Divider />
      <Swap id={sessions === null ? "loading" : "sessions"}>
        {sessions === null ? (
          <ActivityIndicator color={colors.muted} style={styles.loadingRow} />
        ) : (
          sessions.map((session, index) => {
            const client = CLIENT_NAMES[session.client ?? ""] ?? {
              name: "Unknown app",
              icon: "help-circle-outline" as IconName,
            };

            return (
              <View key={session.id}>
                {index > 0 ? <Divider /> : null}
                <View style={styles.deviceRow}>
                  <Ionicons name={client.icon} size={20} color={colors.muted} />
                  <View style={styles.toggleText}>
                    <Text style={[styles.rowLabel, { color: colors.text }]}>{client.name}</Text>
                    <Text style={[styles.toggleHint, { color: session.current ? colors.online : colors.muted }]}>
                      {session.current
                        ? "This device"
                        : `Active ${formatChatDate(session.last_used_at)} · since ${formatDate(session.created_at)}`}
                    </Text>
                  </View>
                  {session.current ? null : (
                    <Button
                      title="Log out"
                      variant="secondary"
                      onPress={() => end(session)}
                      style={styles.deviceButton}
                    />
                  )}
                </View>
              </View>
            );
          })
        )}
      </Swap>
      <Reveal>
        {error ? (
          <Text style={[styles.formMessage, styles.inset, { color: colors.danger }]}>{error}</Text>
        ) : null}
      </Reveal>
    </Section>
  );
}
