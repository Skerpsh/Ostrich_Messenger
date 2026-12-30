import { Alert } from "react-native";

// Asks the user a yes/no question in the system's dialog; resolves true
// for `yes`.
export function confirmDialog(title: string, message: string, yes: string): Promise<boolean> {
  return new Promise((resolve) => {
    Alert.alert(
      title,
      message,
      [
        { text: "Cancel", style: "cancel", onPress: () => resolve(false) },
        { text: yes, style: "destructive", onPress: () => resolve(true) },
      ],
      { cancelable: true, onDismiss: () => resolve(false) },
    );
  });
}
