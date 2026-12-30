// Asks the user a yes/no question in the browser's dialog (React Native
// Web has no Alert); resolves true for OK.
export async function confirmDialog(title: string, message: string, _yes: string): Promise<boolean> {
  return typeof window !== "undefined" && typeof window.confirm === "function" && window.confirm(`${title}\n\n${message}`);
}
