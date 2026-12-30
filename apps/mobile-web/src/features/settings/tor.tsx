import { useState } from "react";
import Ionicons from "@expo/vector-icons/Ionicons";
import { Platform, Text, View } from "react-native";
import { TOR_MODE, TOR_SWITCHABLE } from "@/api/config";
import { ONION_SITE, saveTorMode } from "@/platform/tor";
import { reloadApp } from "@/platform/reload";
import { useAppTheme } from "@/ui/theme";
import Reveal from "@/ui/reveal";
import { Section, styles, ToggleRow } from "./ui";

const FOOTER =
  "Through Tor, the server does not see your IP address. It still knows your account, when you are online and who you talk to. Calls cannot go through Tor: each one asks first, as it shows your IP address to the other person or the call server.";

const HINT =
  Platform.OS === "web"
    ? "Needs Tor on this computer: the Tor service, or Tor Browser open. Ostrich restarts."
    : "Needs Orbot, with Ostrich among the apps it routes. Ostrich restarts.";

// Tor mode (api/config.ts, docs/tor.md): switched here in the desktop app
// and the phone apps; in a browser it is on at the onion address.
export function TorSection() {
  const { colors } = useAppTheme();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (ONION_SITE) {
    return (
      <Section title="Tor" footer={FOOTER}>
        <View style={styles.toggleRow}>
          <Ionicons name="shield-checkmark-outline" size={20} color={colors.muted} />
          <View style={styles.toggleText}>
            <Text style={[styles.rowLabel, { color: colors.text }]}>Connected through Tor</Text>
            <Text style={[styles.toggleHint, { color: colors.muted }]}>
              {"You opened Ostrich at its onion address in Tor Browser."}
            </Text>
          </View>
        </View>
      </Section>
    );
  }

  if (!TOR_SWITCHABLE) {
    return null;
  }

  const change = async (on: boolean) => {
    setError(null);
    setSaving(true);

    try {
      await saveTorMode(on);
      // The desktop app starts again by itself.
      if (Platform.OS !== "web") {
        reloadApp();
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to save");
      setSaving(false);
    }
  };

  return (
    <Section title="Tor" footer={FOOTER}>
      <ToggleRow
        icon="shield-half-outline"
        label="Connect through Tor"
        hint={HINT}
        value={TOR_MODE}
        disabled={saving}
        onChange={change}
      />
      <Reveal>
        {error ? <Text style={[styles.formMessage, styles.inset, { color: colors.danger }]}>{error}</Text> : null}
      </Reveal>
    </Section>
  );
}
