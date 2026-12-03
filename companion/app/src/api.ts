import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface User {
  id: string;
  handle: string;
  displayName: string;
}

export interface Status {
  user: User | null;
  phase: 'idle' | 'signingIn' | 'starting' | 'live' | 'reconnecting';
  roomUrl: string | null;
  encoder: string | null;
  bitrateKbps: number | null;
  limited: boolean;
  /** The low-quality version, while live. */
  low: { state: 'off' | 'waiting' | 'live' | 'retrying' | 'failed'; detail: string } | null;
  warnings: string[];
  audio: { name: string; captured: boolean }[];
  error: string | null;
  hotkeyError: string | null;
  /** Going live first shows the app's picker (Windows). */
  picker: boolean;
  /** What is shared can be chosen, and changed while live (not on X11). */
  chooseSource: boolean;
  /** A newer release: the app installs it on Windows, the system's updates on Linux. */
  update: { version: string; installable: boolean; installing: boolean } | null;
}

export type Preset = '720p30' | '1080p30' | '1080p60' | '1440p60' | '2160p60' | 'source';
export type AudioSetting = 'exceptDiscord' | 'everything' | 'app' | 'none';

export interface Settings {
  server: string;
  preset: Preset;
  bitrateKbps: number | null;
  codec: 'h264' | 'av1';
  encoder: string | null;
  audio: AudioSetting;
  audioApp: string;
  hotkey: string;
  lowQuality: boolean;
  source: string | null;
  /** Where Go live, the tray and the hotkey stream. */
  room: RoomChoice;
}

/** A room chosen in the window; one no longer possible falls back to the user's own. */
export type RoomChoice = { kind: 'mine' } | { kind: 'voice' } | { kind: 'room'; slug: string };

/** A room the user may stream in. */
export interface StreamRoom {
  slug: string;
  kind: 'link' | 'discord';
  /** The owner's display name, or the voice channel's name ("#general"). */
  name: string;
  guild: string | null;
  /** Who is live there now. */
  live: string[];
  url: string;
}

export interface StreamRooms {
  own: StreamRoom;
  /** The room of the Discord voice channel the user is in. */
  voice: StreamRoom | null;
  /** Rooms of others that let the user co-stream, live ones first. */
  others: StreamRoom[];
}

export interface Encoder {
  factory: string;
  label: string;
  codec: 'h264' | 'av1';
  hardware: boolean;
  error: string | null;
}

/** The installed encoders and whether each works on this computer. */
export interface EncoderList {
  encoders: Encoder[];
  /** Whether there is a check, saved or new. */
  checked: boolean;
  /** Whether encoders are being probed now (seconds). */
  checking: boolean;
}

/** A screen or window the picker offers. */
export interface Shareable {
  id: string;
  kind: 'monitor' | 'window';
  title: string;
  width: number;
  height: number;
  /** A PNG data URL, when a frame could be captured. */
  thumbnail: string | null;
}

export interface Account {
  startMode: 'discord_auto' | 'link';
  obsFallback: string;
  roomSlug: string;
  visibility: 'everyone' | 'signed_in' | 'invite_only';
}

/** An error from a command, with the server's code when there is one. */
export interface CmdError {
  code: string;
  message: string;
}

export function isCmdError(e: unknown): e is CmdError {
  return typeof e === 'object' && e !== null && 'code' in e && 'message' in e;
}

export function errorMessage(e: unknown): string {
  return isCmdError(e) ? e.message : String(e);
}

export const commands = {
  status: () => invoke<Status>('status'),
  signIn: () => invoke<void>('sign_in'),
  signOut: () => invoke<void>('sign_out'),
  goLive: (room: string | null, linkFallback: boolean, replace: boolean, source: string | null) =>
    invoke<void>('go_live', { room, linkFallback, replace, source }),
  /** Answers a go-live's question with Cancel: closes the capture it opened. */
  cancelGoLive: () => invoke<void>('cancel_go_live'),
  listSources: () => invoke<Shareable[]>('list_sources'),
  /** Shares something else while live: the picker's choice, or (null) a new choice in the system's dialog. */
  changeSource: (source: string | null) => invoke<void>('change_source', { source }),
  stop: () => invoke<void>('stop'),
  getSettings: () => invoke<Settings>('get_settings'),
  saveSettings: (settings: Settings) => invoke<void>('save_settings', { settings }),
  encoders: () => invoke<EncoderList>('encoders'),
  /** Probes the encoders again; the result comes as an `encoders` event. */
  checkEncoders: () => invoke<void>('check_encoders'),
  account: () => invoke<Account>('account'),
  streamRooms: () => invoke<StreamRooms>('stream_rooms'),
  setRoom: (room: RoomChoice) => invoke<void>('set_room', { room }),
  setStartMode: (mode: Account['startMode']) => invoke<void>('set_start_mode', { mode }),
  setVisibility: (visibility: Account['visibility']) => invoke<void>('set_visibility', { visibility }),
  copyLink: () => invoke<void>('copy_link'),
  openRoom: () => invoke<void>('open_room'),
  /** Installs the newer release and restarts the app (Windows). */
  installUpdate: () => invoke<void>('install_update'),
  quit: () => invoke<void>('quit'),
};

export const events = {
  status: (fn: (s: Status) => void) => listen<Status>('status', (e) => fn(e.payload)),
  encoders: (fn: (l: EncoderList) => void) => listen<EncoderList>('encoders', (e) => fn(e.payload)),
  goLiveRequest: (fn: (room: string | null) => void) => listen<string | null>('go-live-request', (e) => fn(e.payload)),
};
