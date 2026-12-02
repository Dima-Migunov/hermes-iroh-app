// The command palette is a desktop-only affordance; the Android runtime
// never presents it.
export function isMobileRuntime(userAgent: string = navigator.userAgent): boolean {
  return /Android|iPhone|iPad|iPod/i.test(userAgent)
}
