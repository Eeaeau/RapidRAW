import type { LutEntry } from '../store/useLutStore';

export interface LutTraits {
  path: string;
  colourfulness: number;
  tint: number;
}

export type LutTag =
  | 'bw'
  | 'cinematic'
  | 'natural'
  | 'vibrant'
  | 'stylised'
  | 'muted'
  | 'warm'
  | 'cool'
  | 'conversion'
  | 'leica'
  | 'fuji'
  | 'hasselblad'
  | 'film'
  | 'colorLab'
  | 'logLook';

export const LUT_TAGS: Array<LutTag> = [
  'bw',
  'cinematic',
  'natural',
  'vibrant',
  'stylised',
  'muted',
  'warm',
  'cool',
  'conversion',
  'leica',
  'fuji',
  'hasselblad',
  'film',
  'colorLab',
  'logLook',
];

// Words, lower case, that put a look in a category when they appear in its name.
const NAME_RULES: Array<[LutTag, Array<string>]> = [
  ['bw', ['noir', 'monochrom', 'acros', 'achromic', 'silver', 'sepia', 'selenium', '_bw', 'black_and_white', 'mono_']],
  [
    'cinematic',
    [
      'cinema',
      'cinetone',
      'filmtone',
      'blockbuster',
      'hollywood',
      'cinebase',
      'camp_',
      'kodak',
      'fuji_3513',
      'cnst800',
      'eterna',
      'continental',
      'cuban',
      'classic709',
      'classic-neg',
      'classic-chrome',
      'filmbias',
      'leica_classic',
      'leica_eternal',
      'artist',
      'l-log_to_classic',
      '2383',
      'film',
    ],
  ],
  [
    'natural',
    [
      '01_natural',
      't_natural',
      'realistic',
      'leica_natural',
      'leica_standard',
      'leica_contemporary',
      'l-log_to_natural',
      'hasselblad_nature',
      'hasselblad_standard',
      'provia',
      'astia',
      'reala',
      'pro-neg_std',
      'natural',
    ],
  ],
  ['vibrant', ['desert', 'vivid', 'velvia', 'vibrant']],
  [
    'stylised',
    [
      'silky',
      'musician',
      'nostalgy',
      'teal_orange',
      'golden_hour',
      'night_time',
      'deep_forest',
      'violet',
      'fashionablue',
      'romantic',
      'emerald',
      'warm_sky',
      'sengo',
      'bleach',
      'blue',
      'brass',
      'teal',
      'sepia',
      'selenium',
      'cuban',
      'filmbiasoffset',
      'artist',
      'chrome_-_chr',
    ],
  ],
  [
    'conversion',
    ['flog2c-709', 'phocus', 'classic709', 'wdr', 'pro-neg_std', 'n-log_bt2020', 'rec709_medium', 'conversion'],
  ],
];

const SOURCE_RULES: Array<[LutTag, Array<string>]> = [
  ['colorLab', ['colorlab_hdr', 'color lab', 'lumix']],
  ['leica', ['leica', 'l-log', 'the_artist']],
  ['fuji', ['flog2c', 'fuji', 'velvia', 'provia', 'astia', 'acros']],
  ['hasselblad', ['hasselblad']],
  ['film', ['cineon', 'cnst800', 'continental', 'cuban', 'kodak', '2383', 'agfa', 'ektar', 'aerocolor']],
];

// Thresholds read off the numbers of look cubes that output V-Log codes (the HDR-adapted looks). Display-referred cubes
// have a different scale, so the numeric tags are only given to log-in, log-out looks.
const MONO = 0.06;
const MUTED_MAX = 0.17;
const WARM_MIN = 0.04;
const COOL_MAX = -0.04;

const cleanName = (entry: LutEntry) => entry.name.replace(/^(?:londonhdr|colorlab_hdr|looklab)_*/i, '').toLowerCase();

export const tagsOf = (entry: LutEntry, traits?: LutTraits): Set<LutTag> => {
  const name = cleanName(entry);
  const path = `${entry.folder ?? ''}/${entry.name}`.toLowerCase();
  const tags = new Set<LutTag>();
  for (const [tag, words] of NAME_RULES) if (words.some((word) => name.includes(word))) tags.add(tag);
  for (const [tag, words] of SOURCE_RULES) if (words.some((word) => path.includes(word))) tags.add(tag);
  if (entry.logToLog) {
    tags.add('logLook');
    if (traits) {
      tags.delete('bw');
      if (traits.colourfulness < MONO) tags.add('bw');
      else if (traits.colourfulness < MUTED_MAX) tags.add('muted');
      if (traits.tint > WARM_MIN) tags.add('warm');
      else if (traits.tint < COOL_MAX) tags.add('cool');
    }
  }
  return tags;
};
