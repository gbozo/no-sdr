// ============================================================
// Persisted collapsible-panel state
// ============================================================
// Every side panel uses the same sparse map in the store, so defaults stay in
// one place and a new panel does not rewrite any existing preference.

import { store, type PanelId } from '../store/index.js';

type PanelSetter = (value: boolean | ((previous: boolean) => boolean)) => void;

export function usePanelState(id: PanelId): [() => boolean, PanelSetter] {
  const open = () => store.isPanelOpen(id);
  const setOpen: PanelSetter = (value) => {
    store.setPanelOpen(id, typeof value === 'function' ? value(open()) : value);
  };
  return [open, setOpen];
}
