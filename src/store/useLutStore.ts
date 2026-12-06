import { invoke } from '@tauri-apps/api/core';
import { create } from 'zustand';
import type { CameraLog } from '../types/video';

export interface LutEntry {
  name: string;
  path: string;
  isBuiltIn: boolean;
  folder?: string | null;
  /** The file's header says it takes a camera log in and gives it out again: it belongs in log-in, log-out mode. */
  logToLog?: boolean;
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
  // A look that declares log in and log out is a look, whatever its name says ("ARRI_LogC2Video_Classic709_VLog").
  if (entry.isBuiltIn || entry.logToLog || !CAMERA_LOG_NAME.test(entry.name)) return false;
  if (FILM_TO_VIDEO.test(entry.name)) return true;
  const split = LOG_TO.exec(entry.name);
  if (split) return CAMERA_LOG_NAME.test(split[1]) && STANDARD_PICTURE.test(split[2]);
  // No "to": the bare log name ("S-Log3") or a log-to-709 name. Extra style words ("VLog_Leica_Eternal") make it a look.
  const style = entry.name.replace(CAMERA_LOG_NAME, '').replace(/[^a-z]/gi, '');
  return STANDARD_PICTURE.test(entry.name) || style.length < 3;
};

// The camera log a look declares as its input, read from its name ("VLog_Leica_Eternal", "S-Log3 to Rec709"). Names that
// declare no log (display-referred looks, film emulations, "L-Log") return null.
const INPUT_LOGS: Array<[CameraLog, RegExp]> = [
  ['vLog', /(?<![a-z])v[-_ ]?log/i],
  ['sLog3', /(?<![a-z])s[-_ ]?log[-_ ]?3/i],
  ['sLog2', /(?<![a-z])s[-_ ]?log[-_ ]?2/i],
  ['fLog2', /(?<![a-z])f[-_ ]?log[-_ ]?2/i],
  ['nLog', /(?<![a-z])n[-_ ]?log/i],
  ['cLog3', /(?<![a-z])c[-_ ]?log[-_ ]?3/i],
  ['logC4', /log[-_ ]?c[-_ ]?4/i],
  ['logC3', /log[-_ ]?c(?![-_ ]?4)(?![a-z])/i],
  ['appleLog', /apple[-_ ]?log/i],
  ['dLogM', /d[-_ ]?log[-_ ]?m/i],
  ['dLog', /(?<![a-z])d[-_ ]?log/i],
];

export const lutInputLog = (entry: LutEntry): CameraLog | null => {
  if (entry.isBuiltIn) return null;
  // Log-in, log-out looks (the HDR-adapted ones) take Panasonic V-Log, whatever the name of the source look says.
  if (entry.logToLog) return 'vLog';
  const start = entry.name.split(/[-_ ]to[-_ ]/i)[0];
  return INPUT_LOGS.find(([, pattern]) => pattern.test(start))?.[0] ?? null;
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
      entry.folder === b[i].folder &&
      entry.logToLog === b[i].logToLog,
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
