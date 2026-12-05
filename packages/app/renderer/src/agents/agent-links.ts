/**
 * The Agents surface's links (#1369), shared with every card through context so the host
 * sections between the surface and its cards carry nothing new:
 *
 * - `focus`: the `orrery://agent/<id>` route that opened the surface. Its card scrolls into view,
 *   takes focus and is drawn as selected (`useLandOnCard`). It is the route object, a new one
 *   per navigation, so the same link followed twice lands twice; an id the list does not have
 *   selects nothing.
 * - `openSettings`: where a card's "Check its command" goes, Config on that agent's entry
 *   (`agentSettingsUrl`). Absent where the surface has no route table to open it through.
 */
import { createContext, useEffect, useRef } from "react";

export interface AgentLinks {
  focus?: { agentId: string } | undefined;
  openSettings?: ((agentId: string) => void) | undefined;
}

export const AgentLinksContext = createContext<AgentLinks>({});

/**
 * Called by a card: when the latest link names this card, scroll it into view and focus it,
 * once per navigation, whether the card was already drawn or arrives with the list.
 */
export function useLandOnCard(agentId: string, focus: AgentLinks["focus"]) {
  const card = useRef<HTMLElement>(null);
  const landed = useRef<object | undefined>(undefined);
  useEffect(() => {
    if (focus === undefined || focus.agentId !== agentId || landed.current === focus || !card.current) return;
    landed.current = focus;
    card.current.scrollIntoView?.({ block: "nearest" });
    card.current.focus({ preventScroll: true });
  }, [agentId, focus]);
  return card;
}
