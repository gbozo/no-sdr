// ============================================================
// node-sdr — Side-panel drag manager
// ============================================================
// One document-level controller handles every panel handle so a panel can be
// dragged across the left/right split, not just reordered inside one list.

import { Component, onMount, onCleanup } from 'solid-js';
import {
  PANEL_LABELS,
  isFixedPanel,
  movePanel,
  type PanelId,
  type PanelSide,
} from '../lib/panel-layout.js';

const PanelDragManager: Component = () => {
  let dragId: PanelId | null = null;
  let sourceSlot: HTMLElement | null = null;
  let activeCol: HTMLElement | null = null;
  let ghost: HTMLDivElement | null = null;
  let dropLine: HTMLDivElement | null = null;
  let dropSide: PanelSide | null = null;
  let dropIndex = 0;
  let suppressClick: ((event: MouseEvent) => void) | null = null;

  const positionGhost = (event: PointerEvent) => {
    if (!ghost) return;
    ghost.style.left = `${event.clientX + 14}px`;
    ghost.style.top = `${event.clientY + 14}px`;
  };

  const cleanup = () => {
    ghost?.remove();
    dropLine?.remove();
    sourceSlot?.classList.remove('panel-slot-dragging');
    activeCol?.classList.remove('panel-drop-active');
    document.body.classList.remove('panel-dragging');
    document.removeEventListener('pointermove', onPointerMove, true);
    document.removeEventListener('pointerup', onPointerUp, true);
    document.removeEventListener('pointercancel', onPointerCancel, true);
    document.removeEventListener('keydown', onKeyDown, true);

    if (suppressClick) {
      const handler = suppressClick;
      suppressClick = null;
      window.setTimeout(() => document.removeEventListener('click', handler, true), 0);
    }

    dragId = null;
    sourceSlot = null;
    activeCol = null;
    ghost = null;
    dropLine = null;
    dropSide = null;
    dropIndex = 0;
  };

  const onPointerMove = (event: PointerEvent) => {
    if (!dragId) return;
    event.preventDefault();
    positionGhost(event);

    const under = document.elementFromPoint(event.clientX, event.clientY) as HTMLElement | null;
    const col = under?.closest<HTMLElement>('[data-panel-drop-side]') ?? null;

    if (activeCol && activeCol !== col) activeCol.classList.remove('panel-drop-active');
    activeCol = col;

    if (!col) {
      dropSide = null;
      if (dropLine) dropLine.style.display = 'none';
      return;
    }

    col.classList.add('panel-drop-active');
    const side = col.dataset.panelDropSide as PanelSide;
    const colRect = col.getBoundingClientRect();
    const slots = Array.from(
      col.querySelectorAll<HTMLElement>(':scope > [data-panel-id]'),
    ).filter((el) => el.dataset.panelId !== dragId);

    let index = slots.length;
    let lineY = colRect.bottom;
    for (let i = 0; i < slots.length; i++) {
      const rect = slots[i].getBoundingClientRect();
      if (event.clientY < rect.top + rect.height / 2) {
        index = i;
        lineY = rect.top;
        break;
      }
    }

    // Receiver and Signal stay pinned to the top of their side.
    if (index === 0) {
      index = 1;
      const next = slots[1];
      lineY = next
        ? next.getBoundingClientRect().top
        : (slots[0]?.getBoundingClientRect().bottom ?? colRect.top);
    }

    if (dropLine) {
      dropLine.style.left = `${colRect.left}px`;
      dropLine.style.top = `${lineY}px`;
      dropLine.style.width = `${colRect.width}px`;
      dropLine.style.display = 'block';
    }
    dropSide = side;
    dropIndex = index;
  };

  const onPointerUp = (event: PointerEvent) => {
    if (!dragId) return;
    event.preventDefault();
    const id = dragId;
    const side = dropSide;
    const index = dropIndex;
    cleanup();
    if (side) movePanel(id, side, index);
  };

  const onPointerCancel = () => {
    if (!dragId) return;
    cleanup();
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === 'Escape') cleanup();
  };

  const onPointerDown = (event: PointerEvent) => {
    if (dragId) return;
    if (event.pointerType === 'mouse' && event.button !== 0) return;

    const target = event.target as HTMLElement | null;
    const handle = target?.closest<HTMLElement>('[data-panel-drag-handle]');
    if (!handle) return;

    const id = handle.dataset.panelDragHandle as PanelId | undefined;
    if (!id || isFixedPanel(id)) return;

    const slot = handle.closest<HTMLElement>('[data-panel-id]');
    if (!slot) return;

    event.preventDefault();
    event.stopPropagation();

    dragId = id;
    sourceSlot = slot;
    slot.classList.add('panel-slot-dragging');

    ghost = document.createElement('div');
    ghost.className = 'panel-drag-ghost';
    ghost.textContent = PANEL_LABELS[id] ?? id;

    dropLine = document.createElement('div');
    dropLine.className = 'panel-drop-line';
    dropLine.style.display = 'none';

    document.body.append(ghost, dropLine);
    document.body.classList.add('panel-dragging');

    suppressClick = (clickEvent) => {
      clickEvent.preventDefault();
      clickEvent.stopPropagation();
    };
    document.addEventListener('click', suppressClick, true);
    document.addEventListener('pointermove', onPointerMove, true);
    document.addEventListener('pointerup', onPointerUp, true);
    document.addEventListener('pointercancel', onPointerCancel, true);
    document.addEventListener('keydown', onKeyDown, true);

    positionGhost(event);
  };

  onMount(() => {
    document.addEventListener('pointerdown', onPointerDown, true);
    onCleanup(() => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      cleanup();
    });
  });

  return null;
};

export default PanelDragManager;
