// ============================================================
// node-sdr — Panel drag handle
// ============================================================

import { Component } from 'solid-js';

/** Six-dot grip shown in movable panel headers. Drag handling lives in
 *  PanelDragManager so panels can cross between the two sidebars. */
const PanelDragHandle: Component<{ id: string }> = (props) => (
  <span
    data-panel-drag-handle={props.id}
    class="panel-drag-handle shrink-0"
    title="Drag to move panel"
    aria-label="Drag to move panel"
    onClick={(e) => e.stopPropagation()}
  >
    <svg viewBox="0 0 10 14" fill="currentColor" class="w-2.5 h-3.5" aria-hidden="true">
      <circle cx="3" cy="3" r="1.1" />
      <circle cx="7" cy="3" r="1.1" />
      <circle cx="3" cy="7" r="1.1" />
      <circle cx="7" cy="7" r="1.1" />
      <circle cx="3" cy="11" r="1.1" />
      <circle cx="7" cy="11" r="1.1" />
    </svg>
  </span>
);

export default PanelDragHandle;
