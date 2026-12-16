import { useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';

const MIME: Record<string, string> = {
  mp3: 'audio/mpeg',
  wav: 'audio/wav',
  flac: 'audio/flac',
  m4a: 'audio/mp4',
  aac: 'audio/aac',
  ogg: 'audio/ogg',
  opus: 'audio/ogg',
};

/** One-at-a-time preview of an audio file from the media pool, separate from the timeline player. */
class AudioPreview {
  private element: HTMLAudioElement | null = null;
  private url: string | null = null;
  private listeners = new Set<() => void>();
  private request = 0;
  playing: string | null = null;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = () => this.playing;

  private set(path: string | null) {
    this.playing = path;
    this.listeners.forEach((listener) => listener());
  }

  stop() {
    this.request++;
    this.element?.pause();
    this.element = null;
    if (this.url) URL.revokeObjectURL(this.url);
    this.url = null;
    this.set(null);
  }

  /** Playback position as a fraction of the file, or null before it has loaded. */
  progress() {
    const element = this.element;
    return element && element.duration > 0 ? element.currentTime / element.duration : null;
  }

  seek(fraction: number) {
    const element = this.element;
    if (element && element.duration > 0) element.currentTime = Math.min(1, Math.max(0, fraction)) * element.duration;
  }

  async toggle(path: string, from = 0) {
    if (this.playing === path) return this.stop();
    this.stop();
    const request = this.request;
    this.set(path);
    try {
      const bytes = await invoke<ArrayBuffer>(Invokes.VideoAudioPreviewFile, { path });
      if (request !== this.request) return;
      const type = MIME[path.split('.').pop()?.toLowerCase() ?? ''] ?? 'audio/mpeg';
      this.url = URL.createObjectURL(new Blob([bytes], { type }));
      const element = new Audio(this.url);
      element.onloadedmetadata = () => {
        if (from > 0) element.currentTime = Math.min(1, from) * element.duration;
      };
      element.onended = () => request === this.request && this.stop();
      element.onerror = () => request === this.request && this.stop();
      this.element = element;
      await element.play();
    } catch {
      if (request === this.request) this.stop();
    }
  }
}

export const audioPreview = new AudioPreview();

export const usePreviewingPath = () => useSyncExternalStore(audioPreview.subscribe, audioPreview.getSnapshot);
