import { invoke } from '@tauri-apps/api/core';
import { create } from 'zustand';

export interface LutEntry {
  name: string;
  path: string;
  isBuiltIn: boolean;
  folder?: string | null;
}

const CAMERA_LOG_NAME =
  /(?<![a-z])(?:[cdfilnsvz]|apple|canon|gopro|gp|kine|om|samsung)[-_ ]?log|(?<![a-z])(?:log(?:c|[-_ ]c(?![a-z])|3g10)|redlog|cineon|bmd[-_ ]?film)|film[-_ ]to[-_ ](?:extended[-_ ])?video/i;

// "<Log>_to_<something>" is a conversion only when it lands on a standard picture ("V-Log_to_Rec709"). When it lands on a
// style ("L-Log_to_Classic", "V-Log to Teal Orange") it is a look that happens to start from log, so it stays selectable.
const LOG_TO_TARGET = /log.*?[-_ ]to[-_ ](.*)/i;
const STANDARD_TARGET = /709|2020|srgb|sdr|video|display|gamma|bt[-_ ]?\d/i;

export const isCameraLut = (entry: LutEntry) => {
  if (entry.isBuiltIn || !CAMERA_LOG_NAME.test(entry.name)) return false;
  const target = LOG_TO_TARGET.exec(entry.name)?.[1];
  return STANDARD_TARGET.test(target ?? entry.name);
};

interface LutState {
  entries: Array<LutEntry>;
  browsing: boolean;
  setEntries(entries: Array<LutEntry>): void;
  refresh(): Promise<void>;
}

const sameEntries = (a: Array<LutEntry>, b: Array<LutEntry>) =>
  a.length === b.length &&
  a.every(
    (entry, i) =>
      entry.path === b[i].path &&
      entry.name === b[i].name &&
      entry.isBuiltIn === b[i].isBuiltIn &&
      entry.folder === b[i].folder,
  );

export const useLutStore = create<LutState>((set, get) => ({
  entries: [],
  browsing: false,
  setEntries: (entries) => set({ entries }),
  refresh: async () => {
    try {
      const entries = await invoke<Array<LutEntry>>('list_luts');
      if (!sameEntries(entries, get().entries)) set({ entries });
    } catch (err) {
      console.error('Failed to list LUTs:', err);
    }
  },
}));
