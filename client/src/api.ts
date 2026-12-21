import type { DirectoryListing, DriveStatus, SearchListing, ServerInfo } from './types';

const TOKEN_STORAGE_KEY = 'uzidrive_token';

export class UnauthorizedError extends Error {
  constructor(message = 'Authentication required') {
    super(message);
    this.name = 'UnauthorizedError';
  }
}

export function getStoredToken(): string | null {
  try {
    return localStorage.getItem(TOKEN_STORAGE_KEY);
  } catch {
    return null;
  }
}

export function setStoredToken(token: string | null): void {
  try {
    if (token) localStorage.setItem(TOKEN_STORAGE_KEY, token);
    else localStorage.removeItem(TOKEN_STORAGE_KEY);
  } catch {
    // ignore storage errors in private mode
  }
}

function authHeaders(extra?: HeadersInit): Headers {
  const headers = new Headers(extra);
  const tok = getStoredToken();
  if (tok && !headers.has('Authorization')) {
    headers.set('Authorization', `Bearer ${tok}`);
  }
  return headers;
}

async function apiFetch<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, {
    ...init,
    credentials: 'same-origin',
    headers: authHeaders(init?.headers),
  });
  if (res.status === 401) {
    let detail = 'Authentication required';
    try {
      const data = await res.json();
      if (data?.detail) detail = String(data.detail);
    } catch {
      // ignore
    }
    throw new UnauthorizedError(detail);
  }
  if (!res.ok) {
    let detail = `HTTP ${res.status}`;
    try {
      const data = await res.json();
      if (data?.detail) detail = String(data.detail);
      else if (data?.message) detail = String(data.message);
    } catch {
      // ignore non-json error body
    }
    throw new Error(detail);
  }
  return res.json() as Promise<T>;
}

export async function pairWithPin(
  pin: string
): Promise<{ ok: boolean; token?: string; detail?: string; retry_after_secs?: number }> {
  const res = await fetch('/api/pair', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ pin: pin.trim() }),
  });
  const data = await res.json().catch(() => ({ ok: false, detail: `HTTP ${res.status}` }));
  if (res.ok && data?.ok && data?.token) {
    setStoredToken(String(data.token));
  }
  return data;
}

export async function logoutSession(): Promise<void> {
  setStoredToken(null);
  try {
    await fetch('/api/logout', { method: 'POST', credentials: 'same-origin' });
  } catch {
    // ignore
  }
}

export function fetchServerInfo(): Promise<ServerInfo> {
  return apiFetch<ServerInfo>('/api/info');
}

export function fetchDrives(): Promise<{ drives: DriveStatus[] }> {
  return apiFetch<{ drives: DriveStatus[] }>('/api/drives');
}

export function powerOnDrive(driveId: string): Promise<{ ok: boolean; message: string }> {
  return apiFetch(`/api/drives/${encodeURIComponent(driveId)}/on`, { method: 'POST' });
}

export function powerOffDrive(driveId: string): Promise<{ ok: boolean; message: string }> {
  return apiFetch(`/api/drives/${encodeURIComponent(driveId)}/off`, { method: 'POST' });
}

export function cancelDriveOp(driveId: string): Promise<{ ok: boolean; message: string }> {
  return apiFetch(`/api/drives/${encodeURIComponent(driveId)}/cancel`, { method: 'POST' });
}

export function listFiles(
  driveId: string,
  path: string,
  opts: { showHidden?: boolean; sortBy?: string; sortDir?: string } = {}
): Promise<DirectoryListing> {
  const params = new URLSearchParams({
    path,
    show_hidden: String(Boolean(opts.showHidden)),
    sort_by: opts.sortBy || 'name',
    sort_dir: opts.sortDir || 'asc',
  });
  return apiFetch<DirectoryListing>(`/api/drives/${encodeURIComponent(driveId)}/files?${params}`);
}

export function searchFiles(
  driveId: string,
  query: string,
  path: string,
  showHidden = false
): Promise<SearchListing> {
  const params = new URLSearchParams({
    q: query,
    path,
    show_hidden: String(showHidden),
  });
  return apiFetch<SearchListing>(`/api/drives/${encodeURIComponent(driveId)}/search?${params}`);
}

export function getDownloadUrl(driveId: string, path: string): string {
  const params = new URLSearchParams({ path });
  const tok = getStoredToken();
  if (tok) params.set('token', tok);
  return `/api/drives/${encodeURIComponent(driveId)}/download?${params}`;
}

export function getStreamUrl(driveId: string, path: string): string {
  const params = new URLSearchParams({ path });
  const tok = getStoredToken();
  if (tok) params.set('token', tok);
  return `/api/drives/${encodeURIComponent(driveId)}/stream?${params}`;
}

export async function fetchStreamText(driveId: string, path: string): Promise<string> {
  const res = await fetch(getStreamUrl(driveId, path), {
    credentials: 'same-origin',
    headers: authHeaders(),
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return res.text();
}

export function createFolder(driveId: string, path: string, name: string): Promise<{ ok: boolean }> {
  return apiFetch(`/api/drives/${encodeURIComponent(driveId)}/mkdir`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path, name }),
  });
}

export function renameOrMove(
  driveId: string,
  path: string,
  payload: { new_name?: string; dest_dir?: string }
): Promise<{ ok: boolean }> {
  return apiFetch(`/api/drives/${encodeURIComponent(driveId)}/rename`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path, ...payload }),
  });
}

export function deleteEntry(driveId: string, path: string): Promise<{ ok: boolean }> {
  return apiFetch(`/api/drives/${encodeURIComponent(driveId)}/delete`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path }),
  });
}

export function uploadFiles(
  driveId: string,
  path: string,
  files: File[],
  onProgress?: (percent: number) => void
): Promise<{ ok: boolean; count: number }> {
  return new Promise((resolve, reject) => {
    const form = new FormData();
    form.append('path', path);
    form.append('overwrite', 'false');
    for (const file of files) {
      form.append('files', file, file.name);
    }

    const xhr = new XMLHttpRequest();
    xhr.open('POST', `/api/drives/${encodeURIComponent(driveId)}/upload`);
    xhr.withCredentials = true;
    const tok = getStoredToken();
    if (tok) {
      xhr.setRequestHeader('Authorization', `Bearer ${tok}`);
    }

    xhr.upload.onprogress = (evt) => {
      if (evt.lengthComputable && onProgress) {
        onProgress(Math.round((evt.loaded / evt.total) * 100));
      }
    };

    xhr.onload = () => {
      if (xhr.status >= 200 && xhr.status < 300) {
        try {
          resolve(JSON.parse(xhr.responseText));
        } catch {
          resolve({ ok: true, count: files.length });
        }
      } else {
        let msg = `Upload failed (HTTP ${xhr.status})`;
        try {
          const parsed = JSON.parse(xhr.responseText);
          if (parsed?.detail) msg = String(parsed.detail);
        } catch {
          // ignore
        }
        reject(new Error(msg));
      }
    };

    xhr.onerror = () => reject(new Error('Network error while uploading.'));
    xhr.send(form);
  });
}

export function formatBytes(bytes: number): string {
  if (bytes === 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  const i = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  const val = bytes / Math.pow(1024, i);
  return `${val >= 100 || i === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[i]}`;
}

export function formatGigabytes(gb: number | null): string {
  if (gb === null || gb === undefined) return '—';
  if (gb >= 1024) return `${(gb / 1024).toFixed(2)} TB`;
  return `${gb.toFixed(1)} GB`;
}

export function formatDate(mtime: number): string {
  if (!mtime) return '—';
  return new Date(mtime * 1000).toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  });
}
