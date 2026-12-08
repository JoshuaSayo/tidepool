import { createContext, useContext } from "react";

/** True on a Settings section screen in the Android app, which already shows
 * the section's title: cards there leave out their own. */
export const InSection = createContext(false);

export function useInSection() {
  return useContext(InSection);
}
