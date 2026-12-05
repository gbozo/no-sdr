// ============================================================
// node-sdr — Reorderable side-panel list
// ============================================================

import { Component, For, createComponent } from 'solid-js';
import { usePanelLayout, type PanelId, type PanelSide } from '../lib/panel-layout.js';
import {
  AudioControls,
  Bookmarks,
  CodecSettings,
  DongleProfileSelector,
  NoiseReduction,
  ReceiverPanel,
  SignalPanel,
  WaterfallSettings,
} from './ControlPanel.js';
import AudioScope from './AudioScope.js';
import WorldClocks from './WorldClocks.js';
import MarkersPanel from './MarkersPanel.js';
import GaiaWeatherPanel from './GaiaWeatherPanel.js';
import SatelliteTrackPanel from '../satellite/SatelliteTrackPanel.js';
import SatellitePassPanel from '../satellite/SatellitePassPanel.js';

const PANEL_COMPONENTS: Record<PanelId, Component> = {
  receiver: ReceiverPanel,
  profile: DongleProfileSelector,
  noiseReduction: NoiseReduction,
  waterfall: WaterfallSettings,
  bookmarks: Bookmarks,
  satelliteTrack: SatelliteTrackPanel,
  satellitePasses: SatellitePassPanel,
  markers: MarkersPanel,
  signal: SignalPanel,
  audio: AudioControls,
  audioScope: AudioScope,
  compression: CodecSettings,
  worldClocks: WorldClocks,
  gaiaWeather: GaiaWeatherPanel,
};

const SidePanelList: Component<{ side: PanelSide }> = (props) => {
  const layout = usePanelLayout();

  return (
    <div
      data-panel-drop-side={props.side}
      class="flex flex-col gap-3 min-h-0 min-w-0"
    >
      <For each={layout()[props.side]}>
        {(id) => (
          <div data-panel-id={id} class="panel-slot min-w-0">
            {createComponent(PANEL_COMPONENTS[id], {})}
          </div>
        )}
      </For>
    </div>
  );
};

export default SidePanelList;
