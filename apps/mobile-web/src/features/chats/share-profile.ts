import * as Clipboard from "expo-clipboard";
import { Platform, Share } from "react-native";

// Shares the link to the user's profile (the system share sheet where there
// is one), or copies it. "copied" when it went to the clipboard.
export async function shareProfileLink(link: string): Promise<"shared" | "copied"> {
  const shareable = Platform.OS !== "web" || (typeof navigator !== "undefined" && "share" in navigator);

  if (shareable) {
    try {
      await Share.share(Platform.OS === "ios" ? { url: link } : { message: link });
      return "shared";
    } catch {
      // Closed, or not allowed here: copy it instead.
    }
  }

  await Clipboard.setStringAsync(link);
  return "copied";
}
