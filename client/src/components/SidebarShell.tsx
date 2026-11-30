// ============================================================
// Sidebar shell — collapsible left/right column with a header
// ============================================================
// The header stays meaningful in both states: open it shows the panel icon and
// title with the icon acting as the collapse control; collapsed on desktop it
// becomes a narrow rail with the same icon, and on mobile a compact strip with
// icon + title above the main content.

import { Component, JSX, Show } from 'solid-js';

const PanelIcon: Component<{ side: 'left' | 'right' }> = (props) => (
  <svg
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.3"
    stroke-linejoin="round"
    class="w-4 h-4 shrink-0"
    aria-hidden="true"
  >
    <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" />
    <Show
      when={props.side === 'left'}
      fallback={
        <>
          <line x1="10" y1="2.5" x2="10" y2="13.5" />
          <rect x="10.8" y="3.4" width="2.8" height="9.2" fill="currentColor" stroke="none" opacity="0.35" />
        </>
      }
    >
      <line x1="6" y1="2.5" x2="6" y2="13.5" />
      <rect x="2.4" y="3.4" width="2.8" height="9.2" fill="currentColor" stroke="none" opacity="0.35" />
    </Show>
  </svg>
);

interface SidebarShellProps {
  side: 'left' | 'right';
  title: string;
  open: boolean;
  onToggle: () => void;
  children: JSX.Element;
}

const SidebarShell: Component<SidebarShellProps> = (props) => {
  const sideBorder = () => (props.side === 'left' ? 'md:border-r' : 'md:border-l');

  return (
    <Show
      when={props.open}
      fallback={
        <aside
          class={`order-last md:order-none w-full md:w-[30px] bg-sdr-surface
                  border-t md:border-t-0 ${sideBorder()} border-border md:shrink-0`}
        >
          <button
            onClick={props.onToggle}
            class="w-full h-8 flex items-center justify-center gap-2 px-2
                   text-text-dim hover:text-cyan hover:bg-sdr-hover transition-colors"
            title={`Show ${props.title}`}
            aria-label={`Show ${props.title}`}
          >
            <PanelIcon side={props.side} />
            <span class="md:hidden text-[9px] font-mono uppercase tracking-[0.14em]">
              {props.title}
            </span>
          </button>
        </aside>
      }
    >
      <aside
        class={`order-last md:order-none w-full md:w-[300px] bg-sdr-surface
                border-t md:border-t-0 ${sideBorder()} border-border md:shrink-0
                flex flex-col md:min-h-0`}
      >
        <div class="h-8 shrink-0 flex items-center gap-2 px-2 bg-sdr-elevated border-b border-border">
          <button
            onClick={props.onToggle}
            class="p-0.5 rounded-sm text-text-dim hover:text-cyan transition-colors"
            title={`Hide ${props.title}`}
            aria-label={`Hide ${props.title}`}
          >
            <PanelIcon side={props.side} />
          </button>
          <span class="text-[9px] font-mono uppercase tracking-[0.14em] text-text-secondary">
            {props.title}
          </span>
        </div>
        <div class="flex-1 min-h-0 p-3 md:overflow-y-auto">
          {props.children}
        </div>
      </aside>
    </Show>
  );
};

export default SidebarShell;
