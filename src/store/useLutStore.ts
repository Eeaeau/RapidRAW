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

// A conversion names a camera log and lands on a standard picture ("V-Log_to_Rec709", "F-Log2C-709"). A look that merely
// starts from log ("L-Log_to_Classic", "V-Log Look") and a conversion in the other direction ("LUT_709_to_VLog") are not
// camera LUTs, so they stay selectable as looks.
const STANDARD_PICTURE = /709|2020|srgb|sdr|video|display|gamma|bt[-_ ]?\d/i;
const FILM_TO_VIDEO = /film[-_ ]to[-_ ](?:extended[-_ ])?video/i;
const LOG_TO = /^(.*?)[-_ ]to[-_ ](.*)$/i;

export const isCameraLut = (entry: LutEntry) => {
  if (entry.isBuiltIn || !CAMERA_LOG_NAME.test(entry.name)) return false;
  if (FILM_TO_VIDEO.test(entry.name)) return true;
  const split = LOG_TO.exec(entry.name);
  if (split) return CAMERA_LOG_NAME.test(split[1]) && STANDARD_PICTURE.test(split[2]);
  // No "to": the bare log name ("S-Log3") or a log-to-709 name. Extra style words ("VLog_Leica_Eternal") make it a look.
  const style = entry.name.replace(CAMERA_LOG_NAME, '').replace(/[^a-z]/gi, '');
  return STANDARD_PICTURE.test(entry.name) || style.length < 3;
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
