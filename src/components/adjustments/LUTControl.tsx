import { open } from '@tauri-apps/plugin-dialog';
import { Channel, invoke } from '@tauri-apps/api/core';
import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowDownAZ,
  ArrowUpAZ,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  FolderOpen,
  CheckSquare,
  FolderInput,
  LayoutGrid,
  ListOrdered,
  ImageOff,
  RefreshCw,
  Search,
  Star,
  Upload,
  X,
  Trash2,
} from 'lucide-react';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import { AnimatePresence, motion } from 'framer-motion';
import { useContextMenu } from '../../context/ContextMenuContext';
import { toast } from 'react-toastify';
import Slider from '../ui/Slider';
import Switch from '../ui/Switch';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useHoverPreview, withLut } from '../../hooks/useEditorActions';
import type { CameraLog } from '../../types/video';
import { LUT_TAGS, LutTag, LutTraits, tagsOf } from '../../utils/lutTags';
import { LutEntry, isCameraLut, lutInputLog, useLutStore } from '../../store/useLutStore';
import {
  forgetCameraLut,
  useEditedClipLog,
  useEditedFootage,
  useInstalledFrame,
  useVideoKind,
} from '../../store/videoIntegration';
import { CameraLogDropdown } from '../video/inspector/ItemSections';

interface LutPreview {
  path: string;
  thumb: string | null;
}

interface LUTControlProps {
  lutPath: string | null;
  lutName: string | null;
  lutIntensity: number;
  onLutSelect: (path: string, isBuiltIn: boolean, logToLog?: boolean) => void;
  onIntensityChange: (intensity: number) => void;
  logToLog: boolean;
  onLogToLogChange: (logToLog: boolean) => void;
  onClear: () => void;
  onDragStateChange?: (isDragging: boolean) => void;
}

const PREVIEW_SIZE = 112;
const PREVIEW_SIZE_LARGE = 224;
type LutSort = 'listed' | 'asc' | 'desc';
const SORT_KEY = 'rapidraw.lut.sort';
const LARGE_KEY = 'rapidraw.lut.large';
const BUILT_IN_CATEGORY = '__builtin';
const FOOTAGE_CATEGORY = '__footage';
const nextSort = (sort: LutSort): LutSort => (sort === 'listed' ? 'asc' : sort === 'asc' ? 'desc' : 'listed');
const compareNames = (a: LutEntry, b: LutEntry) =>
  a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }) || a.path.localeCompare(b.path);
const PREVIEW_CACHE_IMAGES = 8;
const SUPPORTED_EXTENSIONS = ['cube', '3dl', 'png', 'jpg', 'jpeg', 'tiff'];
const FAVORITES_KEY = 'rapidraw.lut.favorites';
const RECENT_KEY = 'rapidraw.lut.recent';
const MAX_RECENT = 6;

const readStringList = (key: string): string[] => {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((value): value is string => typeof value === 'string') : [];
  } catch {
    return [];
  }
};

const writeStringList = (key: string, values: string[]) => {
  try {
    localStorage.setItem(key, JSON.stringify(values));
  } catch {
    // Persistence is optional; the in-memory list still works.
  }
};

export default function LUTControl({
  lutPath,
  lutName,
  lutIntensity,
  onLutSelect,
  onIntensityChange,
  logToLog,
  onLogToLogChange,
  onClear,
  onDragStateChange,
}: LUTControlProps) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const selectedImagePath = useEditorStore((state) => state.selectedImage?.path ?? null);
  const isImageReady = useEditorStore((state) => state.selectedImage?.isReady ?? false);

  const [isExpanded, setIsExpanded] = useState(false);
  const entries = useLutStore((state) => state.entries);
  const setEntries = useLutStore((state) => state.setEntries);
  const [search, setSearch] = useState('');
  const [sort, setSort] = useState<LutSort>(() => {
    const stored = localStorage.getItem(SORT_KEY);
    return stored === 'asc' || stored === 'desc' ? stored : 'listed';
  });
  const [large, setLarge] = useState(() => localStorage.getItem(LARGE_KEY) === '1');
  const [category, setCategory] = useState<string | null>(null);
  const [activeTags, setActiveTags] = useState<Set<LutTag>>(new Set());
  const [traits, setTraits] = useState<Record<string, LutTraits>>({});
  const [selectMode, setSelectMode] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [lastClicked, setLastClicked] = useState<string | null>(null);
  const [moveOpen, setMoveOpen] = useState(false);
  const [newFolder, setNewFolder] = useState('');
  const [confirmRemove, setConfirmRemove] = useState(false);
  const previewSize = large ? PREVIEW_SIZE_LARGE : PREVIEW_SIZE;
  const gridClass = large ? 'grid grid-cols-2 gap-2' : 'grid grid-cols-3 gap-2';
  const [previews, setPreviews] = useState<Record<string, string | null>>({});
  const [visiblePaths, setVisiblePaths] = useState<Set<string>>(new Set());
  const [favorites, setFavorites] = useState<Set<string>>(() => new Set(readStringList(FAVORITES_KEY)));
  const [recent, setRecent] = useState<string[]>(() => readStringList(RECENT_KEY).slice(0, MAX_RECENT));
  const previewCache = useRef<Map<string, Map<string, string | null>>>(new Map());
  const expandedRef = useRef<HTMLDivElement>(null);
  const hoverPreview = useHoverPreview();
  const inProject = useVideoKind() === 'project';
  const installedFrame = useInstalledFrame();
  const footageLog = useEditedClipLog();
  const footage = useEditedFootage().media;
  const footageLogName = footageLog ? t(`video.inspector.cameraLogs.${footageLog}`) : '';
  const logName = (log: CameraLog | null) => (log ? t(`video.inspector.cameraLogs.${log}`) : '');
  const matchesFootage = (entry: LutEntry) => footageLog !== null && lutInputLog(entry) === footageLog;
  const wrongInput = (entry: LutEntry) => {
    const declared = lutInputLog(entry);
    return footageLog !== null && declared !== null && declared !== footageLog && !isCameraLut(entry);
  };
  const isLocked = (entry: LutEntry) => inProject && isCameraLut(entry) && entry.path !== lutPath;

  const toggleFavorite = (path: string) => {
    setFavorites((previous) => {
      const next = new Set(previous);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
      }
      writeStringList(FAVORITES_KEY, Array.from(next));
      return next;
    });
  };

  const rememberRecent = (path: string) => {
    setRecent((previous) => {
      const next = [path, ...previous.filter((item) => item !== path)].slice(0, MAX_RECENT);
      writeStringList(RECENT_KEY, next);
      return next;
    });
  };

  const handleContextMenu = (event: React.MouseEvent, entry: LutEntry) => {
    if (entry.isBuiltIn) return;

    event.preventDefault();
    event.stopPropagation();

    showContextMenu(event.clientX, event.clientY, [
      {
        label: t('ui.lut.removeLut'),
        icon: Trash2,
        isDestructive: true,
        onClick: async () => {
          try {
            const updatedList = await invoke<LutEntry[]>('remove_lut', { path: entry.path });
            setEntries(updatedList);
            forgetCameraLut(entry.path);
            setPreviews((prev) => {
              const next = { ...prev };
              delete next[entry.path];
              return next;
            });
            previewCache.current.clear();
            if (entry.path === lutPath) {
              onClear();
            }
          } catch (err) {
            console.error('Failed to remove LUT:', err);
            toast.error(String(err));
          }
        },
      },
    ]);
  };

  useEffect(() => {
    void useLutStore.getState().refresh();
  }, []);

  const filteredEntries = useMemo(() => {
    const tokens = search.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const matching = entries.filter((entry) => {
      if (category === FOOTAGE_CATEGORY && !matchesFootage(entry)) return false;
      if (category === BUILT_IN_CATEGORY && !entry.isBuiltIn) return false;
      if (
        category &&
        category !== BUILT_IN_CATEGORY &&
        category !== FOOTAGE_CATEGORY &&
        (entry.isBuiltIn || (entry.folder?.trim() || '') !== category)
      )
        return false;
      if (activeTags.size > 0) {
        const tags = tagsOf(entry, traits[entry.path]);
        if (![...activeTags].every((tag) => tags.has(tag))) return false;
      }
      const name = entry.name.toLowerCase();
      return tokens.every((token) => name.includes(token));
    });
    if (sort === 'listed') return matching;
    return [...matching].sort((a, b) => (sort === 'asc' ? compareNames(a, b) : compareNames(b, a)));
  }, [entries, search, sort, category, activeTags, traits]);

  // The colour character (muted, warm, cool, black and white) of log-in, log-out looks is read from their numbers once.
  useEffect(() => {
    const wanted = entries.filter((entry) => entry.logToLog && !traits[entry.path]).map((entry) => entry.path);
    if (wanted.length === 0) return;
    let cancelled = false;
    invoke<LutTraits[]>('describe_luts', { paths: wanted })
      .then((found) => {
        if (!cancelled)
          setTraits((previous) => ({ ...previous, ...Object.fromEntries(found.map((item) => [item.path, item])) }));
      })
      .catch((err) => console.error('Failed to read LUT traits:', err));
    return () => {
      cancelled = true;
    };
  }, [entries, traits]);

  const tagCounts = useMemo(() => {
    const counts = new Map<LutTag, number>();
    entries.forEach((entry) =>
      tagsOf(entry, traits[entry.path]).forEach((tag) => counts.set(tag, (counts.get(tag) ?? 0) + 1)),
    );
    return counts;
  }, [entries, traits]);

  const categories = useMemo(
    () =>
      Array.from(new Set(entries.filter((entry) => !entry.isBuiltIn).map((entry) => entry.folder?.trim() || '')))
        .filter(Boolean)
        .sort((a, b) => a.localeCompare(b)),
    [entries],
  );
  useEffect(() => {
    if (category === FOOTAGE_CATEGORY && !footageLog) setCategory(null);
    else if (
      category &&
      category !== BUILT_IN_CATEGORY &&
      category !== FOOTAGE_CATEGORY &&
      !categories.includes(category)
    )
      setCategory(null);
  }, [categories, category, footageLog]);

  const previewKey = `${selectedImagePath ?? ''}#${installedFrame ?? ''}#${previewSize}`;

  useEffect(() => {
    setPreviews({});
    setVisiblePaths(new Set());
  }, [previewKey]);

  useEffect(() => {
    setVisiblePaths(new Set());
  }, [filteredEntries]);

  useEffect(() => {
    if (!isExpanded) return;
    const container = expandedRef.current;
    if (!container) return;

    const observer = new IntersectionObserver(
      (observed) => {
        const paths = observed
          .filter((entry) => entry.isIntersecting)
          .map((entry) => (entry.target as HTMLElement).dataset.lutPath)
          .filter((path): path is string => Boolean(path));
        if (paths.length === 0) return;
        setVisiblePaths((previous) => {
          let changed = false;
          const next = new Set(previous);
          paths.forEach((path) => {
            if (!next.has(path)) {
              next.add(path);
              changed = true;
            }
          });
          return changed ? next : previous;
        });
      },
      { rootMargin: '120px' },
    );

    container.querySelectorAll<HTMLElement>('[data-lut-path]').forEach((node) => observer.observe(node));
    return () => observer.disconnect();
  }, [isExpanded, filteredEntries, favorites, recent]);

  const visibleEntries = useMemo(
    () => filteredEntries.filter((entry) => visiblePaths.has(entry.path)),
    [filteredEntries, visiblePaths],
  );

  useEffect(() => {
    if (!isExpanded || !selectedImagePath || !isImageReady || visibleEntries.length === 0) {
      return;
    }

    const imageCache = previewCache.current.get(previewKey) ?? new Map<string, string | null>();
    previewCache.current.delete(previewKey);
    previewCache.current.set(previewKey, imageCache);
    while (previewCache.current.size > PREVIEW_CACHE_IMAGES) {
      previewCache.current.delete(previewCache.current.keys().next().value!);
    }
    const cached: Record<string, string | null> = {};
    const missing: LutEntry[] = [];
    visibleEntries.forEach((entry) => {
      if (imageCache.has(entry.path)) {
        cached[entry.path] = imageCache.get(entry.path) ?? null;
      } else {
        missing.push(entry);
      }
    });
    if (Object.keys(cached).length > 0) {
      setPreviews((previous) => ({ ...previous, ...cached }));
    }
    if (missing.length === 0) return;

    let isActive = true;
    let frame = 0;
    const pending: Record<string, string | null> = {};
    const onPreview = new Channel<LutPreview>();
    onPreview.onmessage = ({ path, thumb }) => {
      imageCache.set(path, thumb);
      if (!isActive) return;
      pending[path] = thumb;
      if (!frame) {
        frame = requestAnimationFrame(() => {
          frame = 0;
          if (isActive) setPreviews((previous) => ({ ...previous, ...pending }));
        });
      }
    };
    const timer = window.setTimeout(() => {
      invoke('generate_lut_previews', {
        luts: missing.map((entry) => ({ path: entry.path, isBuiltIn: entry.isBuiltIn })),
        size: previewSize,
        onPreview,
      }).catch((err) => console.error('Failed to generate LUT previews:', err));
    }, 120);

    return () => {
      isActive = false;
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [isExpanded, selectedImagePath, isImageReady, visibleEntries, installedFrame, previewKey, previewSize]);

  useEffect(() => {
    useLutStore.setState({ browsing: isExpanded });
    return () => useLutStore.setState({ browsing: false });
  }, [isExpanded]);

  const handleImport = async (targetFolder?: string | null) => {
    try {
      const { osPlatform } = useSettingsStore.getState();
      const isAndroid = osPlatform === 'android';

      const selected = await open({
        multiple: true,
        filters: isAndroid
          ? []
          : [
              {
                name: t('ui.lut.filterLabel'),
                extensions: [...SUPPORTED_EXTENSIONS, ...SUPPORTED_EXTENSIONS.map((ext) => ext.toUpperCase())],
              },
            ],
      });
      const sourcePaths = Array.isArray(selected) ? selected : selected ? [selected] : [];
      if (sourcePaths.length === 0) return;

      let validPaths = sourcePaths;
      if (isAndroid) {
        const resolvedNames = await Promise.all(
          sourcePaths.map(async (path) => {
            try {
              return await invoke<string>('resolve_android_content_uri_name', { uriStr: path });
            } catch (e) {
              console.error('Failed to resolve Android URI:', e);
              return path;
            }
          }),
        );
        const allowedExtensions = new Set(SUPPORTED_EXTENSIONS);
        validPaths = sourcePaths.filter((_, index) => {
          const resolvedName = resolvedNames[index];
          const ext = resolvedName.split('.').pop()?.toLowerCase() || '';
          if (!allowedExtensions.has(ext)) {
            console.warn(`Skipping unsupported file: ${resolvedName}`);
            return false;
          }
          return true;
        });
        if (validPaths.length === 0) {
          toast.error(t('ui.lut.importFailed'));
          return;
        }
      }

      const list = await invoke<LutEntry[]>('import_luts', {
        sourcePaths: validPaths,
        folder: targetFolder ?? null,
      });
      previewCache.current.clear();
      setEntries(list);
      setPreviews({});
      setVisiblePaths(new Set());
    } catch (err) {
      console.error('Failed to import LUTs:', err);
      toast.error(t('ui.lut.importFailed'));
    }
  };

  const handleOpenLutFolder = async () => {
    try {
      await invoke('open_luts_folder');
    } catch (err) {
      console.error('Failed to open LUT folder:', err);
      toast.error(String(err));
    }
  };

  const handleRefresh = async () => {
    previewCache.current.clear();
    setPreviews({});
    setVisiblePaths(new Set());
    await useLutStore.getState().refresh();
  };

  const handleSwatchHover = (entry: LutEntry) => {
    if (entry.path === lutPath || isLocked(entry)) {
      hoverPreview.show(null);
      return;
    }
    hoverPreview.show((adjustments) => withLut(adjustments, entry));
  };

  const handleSwatchClick = (entry: LutEntry, event?: React.MouseEvent) => {
    if (selectMode) {
      toggleSelected(entry, event?.shiftKey ?? false);
      return;
    }
    if (isLocked(entry)) return;
    hoverPreview.show(null);
    if (entry.path === lutPath) {
      onClear();
    } else {
      rememberRecent(entry.path);
      onLutSelect(entry.path, entry.isBuiltIn, entry.logToLog === true);
    }
  };

  const favoriteLuts = filteredEntries.filter((entry) => favorites.has(entry.path));
  const favoritePaths = new Set(favoriteLuts.map((entry) => entry.path));
  const filteredPaths = new Set(filteredEntries.map((entry) => entry.path));
  const recentLuts = recent
    .map((path) => entries.find((entry) => entry.path === path))
    .filter((entry): entry is LutEntry => entry !== undefined)
    .filter((entry) => filteredPaths.has(entry.path) && !favoritePaths.has(entry.path));
  const pinnedPaths = new Set([...favoriteLuts, ...recentLuts].map((entry) => entry.path));

  const builtInLuts = filteredEntries.filter((entry) => entry.isBuiltIn && !pinnedPaths.has(entry.path));
  const customLuts = filteredEntries.filter((entry) => !entry.isBuiltIn && !pinnedPaths.has(entry.path));
  const customFolders = (() => {
    const groups = new Map<string, LutEntry[]>();
    customLuts.forEach((entry) => {
      const key = entry.folder?.trim() || '';
      const group = groups.get(key) ?? [];
      group.push(entry);
      groups.set(key, group);
    });
    return Array.from(groups.entries()).sort(([a], [b]) => a.localeCompare(b));
  })();

  const toggleSelected = (entry: LutEntry, range: boolean) => {
    setConfirmRemove(false);
    setSelected((previous) => {
      const next = new Set(previous);
      if (range && lastClicked) {
        const from = displayOrder.findIndex((item) => item.path === lastClicked);
        const to = displayOrder.findIndex((item) => item.path === entry.path);
        if (from >= 0 && to >= 0) {
          displayOrder.slice(Math.min(from, to), Math.max(from, to) + 1).forEach((item) => next.add(item.path));
          return next;
        }
      }
      if (next.has(entry.path)) next.delete(entry.path);
      else next.add(entry.path);
      return next;
    });
    setLastClicked(entry.path);
  };

  const exitSelectMode = () => {
    setSelectMode(false);
    setSelected(new Set());
    setMoveOpen(false);
    setConfirmRemove(false);
  };

  const selectedEntries = entries.filter((entry) => selected.has(entry.path));
  const selectedCustom = selectedEntries.filter((entry) => !entry.isBuiltIn);

  const bulkFavorite = () => {
    const allFavorite = selectedEntries.every((entry) => favorites.has(entry.path));
    setFavorites((previous) => {
      const next = new Set(previous);
      selectedEntries.forEach((entry) => (allFavorite ? next.delete(entry.path) : next.add(entry.path)));
      writeStringList(FAVORITES_KEY, Array.from(next));
      return next;
    });
  };

  const moveSelected = async (folder: string | null) => {
    try {
      const result = await invoke<{ moved: Array<[string, string]>; entries: LutEntry[] }>('move_luts', {
        paths: selectedCustom.map((entry) => entry.path),
        folder,
      });
      const renamed = new Map(result.moved);
      const follow = (paths: string[]) => paths.map((path) => renamed.get(path) ?? path);
      setFavorites((previous) => {
        const next = new Set(follow(Array.from(previous)));
        writeStringList(FAVORITES_KEY, Array.from(next));
        return next;
      });
      setRecent((previous) => {
        const next = follow(previous);
        writeStringList(RECENT_KEY, next);
        return next;
      });
      previewCache.current.clear();
      setPreviews({});
      setVisiblePaths(new Set());
      setEntries(result.entries);
      const current = lutPath ? renamed.get(lutPath) : undefined;
      if (current)
        onLutSelect(current, false, result.entries.find((entry) => entry.path === current)?.logToLog === true);
      setSelected(new Set(follow(Array.from(selected))));
      setMoveOpen(false);
      setNewFolder('');
    } catch (err) {
      console.error('Failed to move LUTs:', err);
      toast.error(String(err));
    }
  };

  const removeSelected = async () => {
    if (!confirmRemove) {
      setConfirmRemove(true);
      return;
    }
    try {
      let list: LutEntry[] | null = null;
      for (const entry of selectedCustom) {
        list = await invoke<LutEntry[]>('remove_lut', { path: entry.path });
        forgetCameraLut(entry.path);
        if (entry.path === lutPath) onClear();
      }
      if (list) setEntries(list);
      previewCache.current.clear();
      setPreviews({});
      setVisiblePaths(new Set());
      exitSelectMode();
    } catch (err) {
      console.error('Failed to remove LUTs:', err);
      toast.error(String(err));
    }
  };

  // Prev/next follow what the list shows, top to bottom, and skip looks that are locked as camera conversions.
  // Recents are left out of the order: stepping adds the chosen look to them, which would reorder the list while stepping.
  const steppable = (entry: LutEntry) => !favoritePaths.has(entry.path);
  const displayOrder = [
    ...favoriteLuts,
    ...filteredEntries.filter((entry) => steppable(entry) && entry.isBuiltIn),
    ...Array.from(
      filteredEntries
        .filter((entry) => steppable(entry) && !entry.isBuiltIn)
        .reduce((groups, entry) => {
          const key = entry.folder?.trim() || '';
          groups.set(key, [...(groups.get(key) ?? []), entry]);
          return groups;
        }, new Map<string, LutEntry[]>()),
    )
      .sort(([a], [b]) => a.localeCompare(b))
      .flatMap(([, group]) => group),
  ];
  const stepLut = (direction: 1 | -1) => {
    const usable = displayOrder.filter((entry) => !isLocked(entry) || entry.path === lutPath);
    if (usable.length === 0) return;
    const index = usable.findIndex((entry) => entry.path === lutPath);
    const target =
      index < 0
        ? usable[direction === 1 ? 0 : usable.length - 1]
        : usable[(index + direction + usable.length) % usable.length];
    hoverPreview.show(null);
    rememberRecent(target.path);
    onLutSelect(target.path, target.isBuiltIn, target.logToLog === true);
  };

  const hasCustomLuts = entries.some((entry) => !entry.isBuiltIn);

  const renderSwatch = (entry: LutEntry) => {
    const thumb = previews[entry.path];
    const isSelected = entry.path === lutPath;
    const isFavorite = favorites.has(entry.path);
    const locked = isLocked(entry);
    return (
      <div key={entry.path} data-lut-path={entry.path} className="relative group">
        <button
          onMouseEnter={() => handleSwatchHover(entry)}
          onMouseLeave={hoverPreview.leave}
          onClick={(event) => handleSwatchClick(entry, event)}
          onContextMenu={entry.isBuiltIn ? undefined : (e) => handleContextMenu(e, entry)}
          aria-disabled={locked}
          className={`w-full flex flex-col rounded-md overflow-hidden bg-bg-tertiary border-2 transition-colors text-left ${
            isSelected
              ? 'border-accent'
              : locked
                ? 'border-transparent opacity-40 cursor-not-allowed'
                : 'border-transparent hover:border-surface'
          }`}
          data-tooltip={
            locked
              ? t('ui.lut.cameraLut')
              : wrongInput(entry)
                ? t('ui.lut.wrongInput', {
                    log: footageLogName,
                    input: logName(lutInputLog(entry)),
                  })
                : entry.name
          }
        >
          <div className={clsx('relative aspect-square w-full', wrongInput(entry) && 'opacity-50')}>
            {thumb === undefined ? (
              <div className="w-full h-full animate-pulse bg-surface" />
            ) : thumb ? (
              <img src={thumb} alt={entry.name} className="w-full h-full object-cover" draggable={false} />
            ) : (
              <div className="w-full h-full flex items-center justify-center text-text-secondary">
                <ImageOff size={18} />
              </div>
            )}
          </div>
          <span className="w-full px-1.5 py-1 text-[10px] leading-3 text-text-secondary truncate">
            {matchesFootage(entry) && <span className="text-accent">● </span>}
            {entry.name}
          </span>
        </button>
        {selectMode && (
          <div
            className={clsx(
              'absolute top-1 left-1 z-10 w-4 h-4 rounded border-2 pointer-events-none',
              selected.has(entry.path) ? 'bg-accent border-accent' : 'bg-black/45 border-white/70',
            )}
          />
        )}
        <button
          type="button"
          onClick={(event) => {
            event.stopPropagation();
            toggleFavorite(entry.path);
          }}
          className={clsx(
            'absolute top-1 right-1 z-10 p-1 rounded-full bg-black/45 hover:bg-black/70 transition-opacity',
            isFavorite ? 'opacity-100' : 'opacity-70 md:opacity-0 md:group-hover:opacity-100 focus-visible:opacity-100',
          )}
          data-tooltip={isFavorite ? t('ui.lut.removeFavorite') : t('ui.lut.addFavorite')}
          aria-label={isFavorite ? t('ui.lut.removeFavorite') : t('ui.lut.addFavorite')}
        >
          <Star size={11} className={isFavorite ? 'fill-amber-400 text-amber-400' : 'text-white/85'} />
        </button>
      </div>
    );
  };

  const renderCustomGroup = (folder: string, groupEntries: LutEntry[], allowImport: boolean) => (
    <div key={folder || '__root'}>
      {(folder || customFolders.length > 1) && (
        <div className="flex items-center justify-between mb-1.5">
          <span className="text-[10px] font-medium uppercase tracking-wider text-text-secondary/80">
            {folder || t('ui.lut.uncategorized')}
          </span>
          {allowImport && (
            <button
              onClick={() => handleImport(folder)}
              className="text-[10px] text-text-secondary hover:text-accent flex items-center gap-1 transition-colors"
              data-tooltip={t('ui.lut.importToFolder')}
            >
              <Upload size={10} />
              {t('ui.lut.import')}
            </button>
          )}
        </div>
      )}
      <div className={gridClass}>{groupEntries.map(renderSwatch)}</div>
    </div>
  );

  return (
    <div className="mb-2">
      {footage && (
        <div className="flex justify-between items-center mb-2">
          <span className="text-sm font-medium text-text-secondary select-none">{t('video.inspector.cameraLog')}</span>
          <CameraLogDropdown media={[footage]} className="w-full max-w-44" />
        </div>
      )}
      <div className="flex justify-between items-center">
        <span className="text-sm font-medium text-text-secondary select-none">{t('ui.lut.label')}</span>
        <div className="flex items-center gap-1">
          {lutName && (
            <button
              onClick={onClear}
              className="flex items-center justify-center p-0.5 rounded-full bg-bg-tertiary hover:bg-surface text-text-secondary hover:text-text-primary transition-colors"
              data-tooltip={t('ui.lut.clearLut')}
            >
              <X size={14} />
            </button>
          )}
          {entries.length > 1 && (
            <>
              <button
                onClick={() => stepLut(-1)}
                className="p-0.5 text-text-secondary hover:text-accent transition-colors"
                data-tooltip={t('ui.lut.previous')}
                aria-label={t('ui.lut.previous')}
              >
                <ChevronLeft size={14} />
              </button>
              <button
                onClick={() => stepLut(1)}
                className="p-0.5 text-text-secondary hover:text-accent transition-colors"
                data-tooltip={t('ui.lut.next')}
                aria-label={t('ui.lut.next')}
              >
                <ChevronRight size={14} />
              </button>
            </>
          )}
          <button
            onClick={() => setIsExpanded((value) => !value)}
            className="flex items-center gap-1 text-sm text-text-secondary select-none cursor-pointer hover:text-accent transition-colors"
            data-tooltip={lutName || t('ui.lut.selectLutFile')}
          >
            <span className="truncate max-w-35 text-right">{lutName || t('ui.lut.select')}</span>
            <ChevronDown size={16} className={`transition-transform duration-200 ${isExpanded ? 'rotate-180' : ''}`} />
          </button>
        </div>
      </div>

      <AnimatePresence initial={false}>
        {lutName && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.2, ease: 'easeInOut' }}
            className="overflow-hidden"
          >
            <div className="mt-3">
              <Slider
                label={t('ui.lut.intensity')}
                min={0}
                max={100}
                step={1}
                value={lutIntensity}
                defaultValue={100}
                onChange={(e) => onIntensityChange(Number(e.target.value))}
                onDragStateChange={onDragStateChange}
                fillOrigin="min"
              />
              {footageLog && lutPath && entries.some((entry) => entry.path === lutPath && matchesFootage(entry)) && (
                <div className="mt-3 text-[11px] text-text-secondary">
                  {t('ui.lut.madeForFootage', { log: footageLogName })}
                </div>
              )}
              <div className="mt-3">
                <Switch
                  label={t('ui.lut.logToLog')}
                  tooltip={t('ui.lut.logToLogTooltip')}
                  checked={logToLog}
                  onChange={onLogToLogChange}
                />
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      <AnimatePresence initial={false}>
        {isExpanded && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.25, ease: 'easeInOut' }}
            className="overflow-hidden"
          >
            <div
              ref={expandedRef}
              className={`${lutName ? '' : 'mt-3'} pb-1 space-y-4`}
              onKeyDown={(event) => {
                if (event.key !== 'Escape') return;
                if (search) {
                  event.stopPropagation();
                  setSearch('');
                } else {
                  setIsExpanded(false);
                }
              }}
            >
              {(entries.length > 4 || search) && (
                <div className="relative">
                  <Search
                    size={14}
                    className="absolute left-2.5 top-1/2 -translate-y-1/2 text-text-secondary pointer-events-none"
                  />
                  <input
                    type="text"
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                    placeholder={t('ui.lut.search')}
                    className="w-full bg-bg-tertiary text-text-primary text-xs rounded-md pl-8 pr-7 py-1.5 placeholder:text-text-secondary/70 focus:outline-none focus:ring-1 focus:ring-accent"
                  />
                  {search && (
                    <button
                      onClick={() => setSearch('')}
                      className="absolute right-2 top-1/2 -translate-y-1/2 text-text-secondary hover:text-text-primary transition-colors"
                      data-tooltip={t('ui.lut.clearSearch')}
                    >
                      <X size={12} />
                    </button>
                  )}
                </div>
              )}

              {entries.length > 4 && (
                <div className="flex items-center gap-1.5">
                  <select
                    value={category ?? ''}
                    onChange={(e) => setCategory(e.target.value || null)}
                    className="flex-1 min-w-0 bg-bg-tertiary text-text-primary text-xs rounded-md px-2 py-1 focus:outline-none focus:ring-1 focus:ring-accent"
                    aria-label={t('ui.lut.category')}
                  >
                    <option value="">{t('ui.lut.allCategories')}</option>
                    {footageLog && (
                      <option value={FOOTAGE_CATEGORY}>{t('ui.lut.matchesFootage', { log: footageLogName })}</option>
                    )}
                    <option value={BUILT_IN_CATEGORY}>{t('ui.lut.filmEmulations')}</option>
                    {categories.map((name) => (
                      <option key={name} value={name}>
                        {name}
                      </option>
                    ))}
                  </select>
                  <button
                    onClick={() => {
                      const next = nextSort(sort);
                      setSort(next);
                      localStorage.setItem(SORT_KEY, next);
                    }}
                    className="p-1 rounded-md bg-bg-tertiary text-text-secondary hover:text-accent transition-colors"
                    data-tooltip={t(`ui.lut.sort.${sort}`)}
                    aria-label={t(`ui.lut.sort.${sort}`)}
                  >
                    {sort === 'asc' ? (
                      <ArrowDownAZ size={14} />
                    ) : sort === 'desc' ? (
                      <ArrowUpAZ size={14} />
                    ) : (
                      <ListOrdered size={14} />
                    )}
                  </button>
                  <button
                    onClick={() => {
                      setLarge(!large);
                      localStorage.setItem(LARGE_KEY, large ? '0' : '1');
                      setPreviews({});
                      setVisiblePaths(new Set());
                    }}
                    className={clsx(
                      'p-1 rounded-md bg-bg-tertiary transition-colors hover:text-accent',
                      large ? 'text-accent' : 'text-text-secondary',
                    )}
                    data-tooltip={t('ui.lut.largeThumbnails')}
                    aria-label={t('ui.lut.largeThumbnails')}
                  >
                    <LayoutGrid size={14} />
                  </button>
                  <button
                    onClick={() => (selectMode ? exitSelectMode() : setSelectMode(true))}
                    className={clsx(
                      'p-1 rounded-md bg-bg-tertiary transition-colors hover:text-accent',
                      selectMode ? 'text-accent' : 'text-text-secondary',
                    )}
                    data-tooltip={t('ui.lut.selectMode')}
                    aria-label={t('ui.lut.selectMode')}
                  >
                    <CheckSquare size={14} />
                  </button>
                </div>
              )}

              {entries.length > 4 && tagCounts.size > 0 && (
                <div className="flex flex-wrap gap-1">
                  {LUT_TAGS.filter((tag) => tagCounts.has(tag)).map((tag) => {
                    const active = activeTags.has(tag);
                    return (
                      <button
                        key={tag}
                        onClick={() =>
                          setActiveTags((previous) => {
                            const next = new Set(previous);
                            if (next.has(tag)) next.delete(tag);
                            else next.add(tag);
                            return next;
                          })
                        }
                        className={clsx(
                          'px-1.5 py-0.5 rounded-full text-[10px] transition-colors',
                          active
                            ? 'bg-accent text-button-text'
                            : 'bg-bg-tertiary text-text-secondary hover:text-text-primary',
                        )}
                      >
                        {t(`ui.lut.tags.${tag}`)} <span className="opacity-60">{tagCounts.get(tag)}</span>
                      </button>
                    );
                  })}
                  {activeTags.size > 0 && (
                    <button
                      onClick={() => setActiveTags(new Set())}
                      className="px-1.5 py-0.5 rounded-full text-[10px] text-text-secondary hover:text-accent"
                    >
                      {t('ui.lut.clearTags')}
                    </button>
                  )}
                </div>
              )}

              {selectMode && (
                <div className="rounded-md bg-bg-tertiary p-2 space-y-2">
                  <div className="flex items-center justify-between text-xs text-text-secondary">
                    <span>{t('ui.lut.selectedCount', { count: selected.size })}</span>
                    <button
                      onClick={() => setSelected(new Set(displayOrder.map((entry) => entry.path)))}
                      className="hover:text-accent transition-colors"
                    >
                      {t('ui.lut.selectAll')}
                    </button>
                  </div>
                  {selected.size > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        onClick={bulkFavorite}
                        className="flex items-center gap-1 px-2 py-1 rounded-md bg-surface text-xs text-text-primary hover:text-accent transition-colors"
                      >
                        <Star size={12} />
                        {t('ui.lut.favoriteSelected')}
                      </button>
                      {selectedCustom.length > 0 && (
                        <>
                          <button
                            onClick={() => setMoveOpen((open) => !open)}
                            className="flex items-center gap-1 px-2 py-1 rounded-md bg-surface text-xs text-text-primary hover:text-accent transition-colors"
                          >
                            <FolderInput size={12} />
                            {t('ui.lut.moveSelected')}
                          </button>
                          <button
                            onClick={removeSelected}
                            className="flex items-center gap-1 px-2 py-1 rounded-md bg-surface text-xs text-red-400 hover:text-red-300 transition-colors"
                          >
                            <Trash2 size={12} />
                            {confirmRemove
                              ? t('ui.lut.confirmRemove', { count: selectedCustom.length })
                              : t('ui.lut.removeLut')}
                          </button>
                        </>
                      )}
                    </div>
                  )}
                  {moveOpen && selectedCustom.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="flex flex-wrap gap-1.5">
                        <button
                          onClick={() => moveSelected(null)}
                          className="px-2 py-1 rounded-md bg-surface text-xs text-text-primary hover:text-accent transition-colors"
                        >
                          {t('ui.lut.uncategorized')}
                        </button>
                        {categories.map((name) => (
                          <button
                            key={name}
                            onClick={() => moveSelected(name)}
                            className="px-2 py-1 rounded-md bg-surface text-xs text-text-primary hover:text-accent transition-colors"
                          >
                            {name}
                          </button>
                        ))}
                      </div>
                      <div className="flex gap-1.5">
                        <input
                          value={newFolder}
                          onChange={(e) => setNewFolder(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter' && newFolder.trim()) void moveSelected(newFolder.trim());
                          }}
                          placeholder={t('ui.lut.newFolder')}
                          className="flex-1 min-w-0 bg-surface text-text-primary text-xs rounded-md px-2 py-1 focus:outline-none focus:ring-1 focus:ring-accent"
                        />
                        <button
                          disabled={!newFolder.trim()}
                          onClick={() => moveSelected(newFolder.trim())}
                          className="px-2 py-1 rounded-md bg-surface text-xs text-text-primary hover:text-accent disabled:opacity-40 transition-colors"
                        >
                          {t('ui.lut.create')}
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              )}

              {(search || category || activeTags.size > 0) && (
                <div className="px-1 text-[10px] text-text-secondary/80">
                  {t('ui.lut.resultCount', { count: filteredEntries.length })}
                </div>
              )}

              {entries.length > 0 && filteredEntries.length === 0 ? (
                <div className="py-6 text-center text-xs text-text-secondary">{t('ui.lut.noResults')}</div>
              ) : (
                <>
                  {favoriteLuts.length > 0 && (
                    <div>
                      <span className="text-sm font-medium text-text-secondary select-none block mb-2">
                        {t('ui.lut.favorites')}
                      </span>
                      <div className={gridClass}>{favoriteLuts.map(renderSwatch)}</div>
                    </div>
                  )}

                  {recentLuts.length > 0 && (
                    <div>
                      <span className="text-sm font-medium text-text-secondary select-none block mb-2">
                        {t('ui.lut.recent')}
                      </span>
                      <div className={gridClass}>{recentLuts.map(renderSwatch)}</div>
                    </div>
                  )}

                  {builtInLuts.length > 0 && (
                    <div>
                      <span className="text-sm font-medium text-text-secondary select-none block mb-2">
                        {t('ui.lut.filmEmulations')}
                      </span>
                      <div className={gridClass}>{builtInLuts.map(renderSwatch)}</div>
                    </div>
                  )}

                  {!search && (
                    <div>
                      <div className="flex items-center justify-between mb-2">
                        <span className="text-sm font-medium text-text-secondary select-none">
                          {t('ui.lut.customLuts')}
                        </span>
                        <div className="flex items-center gap-2">
                          <button
                            onClick={handleOpenLutFolder}
                            className="text-text-secondary hover:text-accent transition-colors"
                            data-tooltip={t('ui.lut.openFolder')}
                            aria-label={t('ui.lut.openFolder')}
                          >
                            <FolderOpen size={12} />
                          </button>
                          <button
                            onClick={handleRefresh}
                            className="text-text-secondary hover:text-accent transition-colors"
                            data-tooltip={t('ui.lut.refresh')}
                            aria-label={t('ui.lut.refresh')}
                          >
                            <RefreshCw size={12} />
                          </button>
                          {hasCustomLuts && (
                            <button
                              onClick={() => handleImport()}
                              className="text-xs text-text-secondary hover:text-accent flex items-center gap-1 transition-colors"
                              data-tooltip={t('ui.lut.import')}
                            >
                              <Upload size={12} />
                              {t('ui.lut.import')}
                            </button>
                          )}
                        </div>
                      </div>

                      {!hasCustomLuts ? (
                        <button
                          onClick={() => handleImport()}
                          className="w-full flex items-center justify-center gap-1.5 py-4 rounded-md bg-bg-tertiary hover:bg-surface border-2 border-dashed border-text-secondary/20 hover:border-text-secondary/40 text-sm text-text-primary transition-colors cursor-pointer"
                        >
                          <Upload size={16} />
                          {t('ui.lut.import')}
                        </button>
                      ) : (
                        <div className="space-y-3">
                          {customFolders.map(([folder, folderEntries]) =>
                            renderCustomGroup(folder, folderEntries, true),
                          )}

                          <div className={gridClass}>
                            <button
                              onClick={() => handleImport()}
                              className="flex flex-col items-center justify-center gap-1.5 rounded-md bg-bg-tertiary border-2 border-dashed border-text-secondary/25 hover:border-accent text-text-secondary hover:text-text-primary transition-all duration-150 cursor-pointer aspect-square"
                              data-tooltip={t('ui.lut.import')}
                            >
                              <Upload size={18} />
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                  )}

                  {search && customLuts.length > 0 && (
                    <div>
                      <span className="text-sm font-medium text-text-secondary select-none block mb-2">
                        {t('ui.lut.customLuts')}
                      </span>
                      <div className="space-y-3">
                        {customFolders.map(([folder, folderEntries]) =>
                          renderCustomGroup(folder, folderEntries, false),
                        )}
                      </div>
                    </div>
                  )}
                </>
              )}
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
