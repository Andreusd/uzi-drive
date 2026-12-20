export type DriveState = 'off' | 'disconnected' | 'locked' | 'unlocked' | 'mounted' | 'stale';
export type DriveKind = 'external' | 'internal';

export interface BusyProcess {
  pid: number;
  comm: string;
  label: string;
}

export interface DriveOperation {
  drive_id: string;
  action: 'waking' | 'unlocking' | 'mounting' | 'waiting_busy' | 'powering_off' | string;
  message: string;
  blockers?: BusyProcess[];
  pid?: number;
  updated_at?: number;
}

export interface DriveStatus {
  drive_id: string;
  name: string;
  kind?: DriveKind;
  read_only?: boolean;
  state: DriveState;
  mountpoint: string;
  disk_device: string | null;
  crypto_device: string | null;
  mapper_path: string | null;
  port_disabled: boolean;
  keyring_saved: boolean;
  total_gb: number | null;
  used_gb: number | null;
  free_gb: number | null;
  busy_processes: BusyProcess[];
  operation: DriveOperation | null;
}

export interface ServerInfo {
  name: string;
  version: string;
  hostname: string;
  lan_ip: string;
  port: number;
  lan_url: string;
  tls?: boolean;
  require_pin?: boolean;
  authenticated?: boolean;
  drive_count: number;
}

export type FileCategory = 'folder' | 'video' | 'audio' | 'image' | 'pdf' | 'text' | 'archive' | 'file';

export interface FileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size: number;
  mtime: number;
  category: FileCategory;
  mime_type: string;
  extension: string;
  is_hidden: boolean;
}

export interface Breadcrumb {
  name: string;
  path: string;
}

export interface DirectoryListing {
  drive_id: string;
  drive_name: string;
  path: string;
  parent: string | null;
  breadcrumbs: Breadcrumb[];
  total: number;
  folders_count: number;
  files_count: number;
  entries: FileEntry[];
}

export interface SearchListing {
  drive_id: string;
  query: string;
  base_path: string;
  total: number;
  truncated: boolean;
  entries: FileEntry[];
}
