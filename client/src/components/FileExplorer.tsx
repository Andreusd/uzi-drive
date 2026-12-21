import { useCallback, useEffect, useRef, useState } from 'react';
import {
  ArrowDown,
  ArrowUp,
  ChevronRight,
  Download,
  Eye,
  EyeOff,
  File,
  FileArchive,
  FileAudio,
  FileImage,
  FileText,
  FileVideo,
  Folder,
  FolderPlus,
  HardDrive,
  Home,
  LayoutGrid,
  List,
  Loader2,
  Pencil,
  Power,
  RefreshCw,
  Search,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import {
  createFolder,
  deleteEntry,
  formatBytes,
  formatDate,
  getDownloadUrl,
  getStreamUrl,
  listFiles,
  renameOrMove,
  searchFiles,
  uploadFiles,
} from '../api';
import type { DirectoryListing, DriveStatus, FileCategory, FileEntry } from '../types';
import PhotoViewer from './PhotoViewer';
import PreviewModal from './PreviewModal';

interface FileExplorerProps {
  drive: DriveStatus | null;
  onPowerOn: (drive: DriveStatus) => void;
  onToast: (msg: string, tone?: 'info' | 'success' | 'error') => void;
}

function EntryIcon({ category, className = 'h-5 w-5' }: { category: FileCategory; className?: string }) {
  switch (category) {
    case 'folder':
      return <Folder className={`${className} text-amber-400 fill-amber-400/15`} />;
    case 'video':
      return <FileVideo className={`${className} text-purple-400`} />;
    case 'audio':
      return <FileAudio className={`${className} text-pink-400`} />;
    case 'image':
      return <FileImage className={`${className} text-emerald-400`} />;
    case 'pdf':
      return <FileText className={`${className} text-red-400`} />;
    case 'text':
      return <FileText className={`${className} text-sky-400`} />;
    case 'archive':
      return <FileArchive className={`${className} text-orange-400`} />;
    default:
      return <File className={`${className} text-neutral-400`} />;
  }
}

export default function FileExplorer({ drive, onPowerOn, onToast }: FileExplorerProps) {
  const [currentPath, setCurrentPath] = useState('');
  const [listing, setListing] = useState<DirectoryListing | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [viewMode, setViewMode] = useState<'list' | 'grid'>('list');
  const [sortBy, setSortBy] = useState<'name' | 'size' | 'mtime' | 'type'>('name');
  const [sortDir, setSortDir] = useState<'asc' | 'desc'>('asc');
  const [showHidden, setShowHidden] = useState(false);

  const [searchInput, setSearchInput] = useState('');
  const [activeSearch, setActiveSearch] = useState<string | null>(null);
  const [searchResults, setSearchResults] = useState<FileEntry[] | null>(null);
  const [searchTruncated, setSearchTruncated] = useState(false);

  const [previewEntry, setPreviewEntry] = useState<FileEntry | null>(null);
  const [photoViewerIndex, setPhotoViewerIndex] = useState<number | null>(null);
  const [failedThumbs, setFailedThumbs] = useState<Record<string, boolean>>({});
  const [isDragging, setIsDragging] = useState(false);
  const [uploadPct, setUploadPct] = useState<number | null>(null);
  const [uploadCount, setUploadCount] = useState(0);

  // Modals
  const [mkdirOpen, setMkdirOpen] = useState(false);
  const [newFolderName, setNewFolderName] = useState('');
  const [renameTarget, setRenameTarget] = useState<FileEntry | null>(null);
  const [renameName, setRenameName] = useState('');
  const [deleteTarget, setDeleteTarget] = useState<FileEntry | null>(null);
  const [mutating, setMutating] = useState(false);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);

  const driveId = drive?.drive_id || null;
  const isMounted = drive?.state === 'mounted';
  const isInternal = drive?.kind === 'internal';
  const isReadOnly = Boolean(drive?.read_only);

  // Reset path when switching drives
  useEffect(() => {
    setCurrentPath('');
    setActiveSearch(null);
    setSearchInput('');
    setSearchResults(null);
    setPreviewEntry(null);
    setPhotoViewerIndex(null);
    setFailedThumbs({});
    setError(null);
  }, [driveId]);

  const loadDirectory = useCallback(async () => {
    if (!driveId || !isMounted) {
      setListing(null);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const data = await listFiles(driveId, currentPath, {
        showHidden,
        sortBy,
        sortDir,
      });
      setListing(data);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load files');
    } finally {
      setLoading(false);
    }
  }, [driveId, isMounted, currentPath, showHidden, sortBy, sortDir]);

  useEffect(() => {
    if (!activeSearch) {
      loadDirectory();
    }
  }, [loadDirectory, activeSearch]);

  const runSearch = async (e?: React.FormEvent) => {
    if (e) e.preventDefault();
    const q = searchInput.trim();
    if (!driveId || !isMounted) return;
    if (!q) {
      setActiveSearch(null);
      setSearchResults(null);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const res = await searchFiles(driveId, q, currentPath, showHidden);
      setActiveSearch(q);
      setSearchResults(res.entries);
      setSearchTruncated(res.truncated);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Search failed');
    } finally {
      setLoading(false);
    }
  };

  const clearSearch = () => {
    setSearchInput('');
    setActiveSearch(null);
    setSearchResults(null);
  };

  const handleUpload = async (fileList: FileList | File[]) => {
    if (!driveId || !isMounted || isReadOnly) return;
    const files = Array.from(fileList);
    if (!files.length) return;
    setUploadCount(files.length);
    setUploadPct(0);
    try {
      const res = await uploadFiles(driveId, currentPath, files, (pct) => setUploadPct(pct));
      onToast(`Uploaded ${res.count} file${res.count === 1 ? '' : 's'}`, 'success');
      await loadDirectory();
    } catch (err) {
      onToast(err instanceof Error ? err.message : 'Upload failed', 'error');
    } finally {
      setUploadPct(null);
      setUploadCount(0);
      if (fileInputRef.current) fileInputRef.current.value = '';
    }
  };

  const handleCreateFolder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!driveId || !newFolderName.trim()) return;
    setMutating(true);
    try {
      await createFolder(driveId, currentPath, newFolderName.trim());
      onToast(`Created folder "${newFolderName.trim()}"`, 'success');
      setMkdirOpen(false);
      setNewFolderName('');
      await loadDirectory();
    } catch (err) {
      onToast(err instanceof Error ? err.message : 'Could not create folder', 'error');
    } finally {
      setMutating(false);
    }
  };

  const handleRename = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!driveId || !renameTarget || !renameName.trim()) return;
    setMutating(true);
    try {
      await renameOrMove(driveId, renameTarget.path, { new_name: renameName.trim() });
      onToast(`Renamed to "${renameName.trim()}"`, 'success');
      setRenameTarget(null);
      setRenameName('');
      if (activeSearch) await runSearch();
      else await loadDirectory();
    } catch (err) {
      onToast(err instanceof Error ? err.message : 'Rename failed', 'error');
    } finally {
      setMutating(false);
    }
  };

  const handleDelete = async () => {
    if (!driveId || !deleteTarget) return;
    setMutating(true);
    try {
      await deleteEntry(driveId, deleteTarget.path);
      onToast(`Deleted "${deleteTarget.name}"`, 'success');
      setDeleteTarget(null);
      if (activeSearch) await runSearch();
      else await loadDirectory();
    } catch (err) {
      onToast(err instanceof Error ? err.message : 'Delete failed', 'error');
    } finally {
      setMutating(false);
    }
  };

  const displayedEntries = searchResults ?? listing?.entries ?? [];
  const imageEntries = displayedEntries.filter((e) => !e.is_dir && e.category === 'image');

  const openEntry = (entry: FileEntry) => {
    if (entry.is_dir) {
      clearSearch();
      setPhotoViewerIndex(null);
      setCurrentPath(entry.path);
    } else if (entry.category === 'image') {
      const idx = imageEntries.findIndex((img) => img.path === entry.path);
      if (idx >= 0) {
        setPhotoViewerIndex(idx);
      } else {
        setPreviewEntry(entry);
      }
    } else {
      setPreviewEntry(entry);
    }
  };

  const toggleSort = (col: 'name' | 'size' | 'mtime' | 'type') => {
    if (sortBy === col) {
      setSortDir((d) => (d === 'asc' ? 'desc' : 'asc'));
    } else {
      setSortBy(col);
      setSortDir(col === 'mtime' || col === 'size' ? 'desc' : 'asc');
    }
  };

  if (!drive) {
    return (
      <div className="rounded-2xl border border-neutral-800 bg-neutral-900/40 p-12 text-center text-neutral-400">
        Select a drive above to explore its files.
      </div>
    );
  }

  if (!isMounted) {
    const busy = Boolean(drive.operation);
    return (
      <div className="rounded-2xl border border-neutral-800 bg-neutral-900/50 p-10 sm:p-14 text-center space-y-4">
        <div className="mx-auto flex h-14 w-14 items-center justify-center rounded-2xl bg-neutral-800/80 border border-neutral-700/60 text-neutral-400">
          {busy ? <Loader2 className="h-7 w-7 animate-spin text-sky-400" /> : <HardDrive className="h-7 w-7" />}
        </div>
        <div className="space-y-1">
          <h3 className="text-lg font-semibold text-neutral-100">
            {drive.name} is currently {drive.state.toUpperCase()}
          </h3>
          <p className="text-sm text-neutral-400 max-w-md mx-auto">
            {busy
              ? drive.operation?.message
              : isInternal
                ? `Internal directory "${drive.mountpoint}" is currently unavailable.`
                : 'Turn the drive ON to wake its USB port, auto-unlock BitLocker, and browse files over LAN.'}
          </p>
        </div>
        {!busy && !isInternal && (
          <button
            type="button"
            onClick={() => onPowerOn(drive)}
            className="inline-flex items-center gap-2 rounded-xl bg-amber-500 hover:bg-amber-400 px-5 py-2.5 text-sm font-semibold text-neutral-950 shadow-md shadow-amber-500/20 transition-colors cursor-pointer"
          >
            <Power className="h-4 w-4" />
            Turn ON {drive.name}
          </button>
        )}
      </div>
    );
  }

  return (
    <section
      className="relative rounded-2xl border border-neutral-700 bg-neutral-900/90 overflow-hidden"
      onDragEnter={(e) => {
        if (isReadOnly) return;
        e.preventDefault();
        dragDepthRef.current += 1;
        setIsDragging(true);
      }}
      onDragOver={(e) => {
        if (isReadOnly) return;
        e.preventDefault();
      }}
      onDragLeave={(e) => {
        if (isReadOnly) return;
        e.preventDefault();
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) setIsDragging(false);
      }}
      onDrop={(e) => {
        if (isReadOnly) return;
        e.preventDefault();
        dragDepthRef.current = 0;
        setIsDragging(false);
        if (e.dataTransfer.files?.length) {
          handleUpload(e.dataTransfer.files);
        }
      }}
    >
      {/* Drag-and-Drop Overlay */}
      {isDragging && !isReadOnly && (
        <div className="absolute inset-0 z-30 flex flex-col items-center justify-center bg-neutral-950/90 border-2 border-dashed border-amber-400/80 rounded-2xl backdrop-blur-sm pointer-events-none">
          <Upload className="h-12 w-12 text-amber-400 mb-3 animate-bounce" />
          <p className="text-base font-semibold text-neutral-100">Drop files to upload to {drive.name}</p>
          <p className="text-xs text-neutral-400 mt-1 font-mono">/{currentPath}</p>
        </div>
      )}

      {/* Hidden File Input */}
      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="hidden"
        onChange={(e) => {
          if (e.target.files?.length) handleUpload(e.target.files);
        }}
      />

      {/* Toolbar */}
      <div className="flex flex-col gap-3 p-4 border-b border-neutral-700/80 bg-neutral-950/40">
        {/* Top Row: Breadcrumbs + Primary Write Actions */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <nav className="flex items-center gap-1 text-sm overflow-x-auto py-0.5 min-w-0">
            {(listing?.breadcrumbs ?? [{ name: drive.name, path: '' }]).map((crumb, i, arr) => {
              const isLast = i === arr.length - 1;
              return (
                <div key={crumb.path || 'root'} className="flex items-center gap-1 shrink-0">
                  {i > 0 && <ChevronRight className="h-3.5 w-3.5 text-neutral-600" />}
                  <button
                    type="button"
                    onClick={() => {
                      clearSearch();
                      setCurrentPath(crumb.path);
                    }}
                    className={`inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-xs sm:text-sm transition-colors cursor-pointer ${
                      isLast
                        ? 'font-semibold text-amber-300 bg-amber-500/10'
                        : 'text-neutral-300 hover:bg-neutral-800 hover:text-neutral-100'
                    }`}
                  >
                    {i === 0 && <Home className="h-3.5 w-3.5" />}
                    <span>{crumb.name}</span>
                  </button>
                </div>
              );
            })}
          </nav>

          <div className="flex items-center gap-2 shrink-0">
            {isReadOnly ? (
              <span className="inline-flex items-center gap-1.5 rounded-xl bg-sky-500/10 border border-sky-500/25 px-3 py-1.5 text-xs font-medium text-sky-300">
                <Eye className="h-3.5 w-3.5" />
                Read-only
              </span>
            ) : (
              <>
                <button
                  type="button"
                  onClick={() => fileInputRef.current?.click()}
                  disabled={uploadPct !== null}
                  className="inline-flex items-center gap-1.5 rounded-xl bg-amber-500 hover:bg-amber-400 px-3 py-1.5 text-xs font-semibold text-neutral-950 transition-colors disabled:opacity-50 cursor-pointer"
                >
                  <Upload className="h-3.5 w-3.5" />
                  Upload
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setNewFolderName('');
                    setMkdirOpen(true);
                  }}
                  className="inline-flex items-center gap-1.5 rounded-xl bg-neutral-800 hover:bg-neutral-700 border border-neutral-700/80 px-3 py-1.5 text-xs font-medium text-neutral-200 transition-colors cursor-pointer"
                >
                  <FolderPlus className="h-3.5 w-3.5" />
                  <span className="hidden sm:inline">New Folder</span>
                </button>
              </>
            )}
            {currentPath && (
              <a
                href={getDownloadUrl(drive.drive_id, currentPath)}
                className="inline-flex items-center gap-1.5 rounded-xl bg-neutral-800 hover:bg-neutral-700 border border-neutral-700/80 px-3 py-1.5 text-xs font-medium text-neutral-200 transition-colors"
                title="Download current folder as ZIP"
              >
                <Download className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">ZIP</span>
              </a>
            )}
          </div>
        </div>

        {/* Bottom Row: Search + View/Sort Controls */}
        <div className="flex flex-wrap items-center justify-between gap-2.5">
          <form onSubmit={runSearch} className="relative flex-1 min-w-[200px] max-w-md">
            <Search className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 h-4 w-4 text-neutral-500" />
            <input
              type="text"
              value={searchInput}
              onChange={(e) => setSearchInput(e.target.value)}
              placeholder={`Search in ${currentPath ? currentPath.split('/').pop() : drive.name}...`}
              className="w-full rounded-xl bg-neutral-900 border border-neutral-800 pl-9 pr-8 py-1.5 text-xs sm:text-sm text-neutral-100 placeholder-neutral-500 focus:border-amber-500/60 focus:outline-none"
            />
            {(searchInput || activeSearch) && (
              <button
                type="button"
                onClick={clearSearch}
                className="absolute right-2 top-1/2 -translate-y-1/2 rounded p-0.5 text-neutral-400 hover:text-neutral-100 cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </form>

          <div className="flex items-center gap-1.5">
            <select
              value={sortBy}
              onChange={(e) => setSortBy(e.target.value as 'name' | 'size' | 'mtime' | 'type')}
              className="rounded-lg bg-neutral-900 border border-neutral-800 px-2.5 py-1.5 text-xs text-neutral-300 focus:border-amber-500/60 focus:outline-none cursor-pointer"
              aria-label="Sort by"
            >
              <option value="name">Name</option>
              <option value="size">Size</option>
              <option value="mtime">Modified</option>
              <option value="type">Type</option>
            </select>
            <button
              type="button"
              onClick={() => setSortDir((d) => (d === 'asc' ? 'desc' : 'asc'))}
              className="rounded-lg bg-neutral-900 border border-neutral-800 p-1.5 text-neutral-300 hover:bg-neutral-800 transition-colors cursor-pointer"
              title={`Sort ${sortDir === 'asc' ? 'Ascending' : 'Descending'}`}
            >
              {sortDir === 'asc' ? <ArrowUp className="h-3.5 w-3.5" /> : <ArrowDown className="h-3.5 w-3.5" />}
            </button>
            <button
              type="button"
              onClick={() => setShowHidden((h) => !h)}
              className={`rounded-lg border p-1.5 transition-colors cursor-pointer ${
                showHidden
                  ? 'bg-amber-500/15 border-amber-500/35 text-amber-300'
                  : 'bg-neutral-900 border-neutral-800 text-neutral-400 hover:bg-neutral-800'
              }`}
              title={showHidden ? 'Hide system/hidden files' : 'Show system/hidden files'}
            >
              {showHidden ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
            </button>
            <div className="inline-flex rounded-lg bg-neutral-900 border border-neutral-800 p-0.5">
              <button
                type="button"
                onClick={() => setViewMode('list')}
                className={`rounded-md p-1 transition-colors cursor-pointer ${
                  viewMode === 'list' ? 'bg-neutral-800 text-amber-300' : 'text-neutral-400 hover:text-neutral-200'
                }`}
                title="List view"
              >
                <List className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => setViewMode('grid')}
                className={`rounded-md p-1 transition-colors cursor-pointer ${
                  viewMode === 'grid' ? 'bg-neutral-800 text-amber-300' : 'text-neutral-400 hover:text-neutral-200'
                }`}
                title="Grid view"
              >
                <LayoutGrid className="h-3.5 w-3.5" />
              </button>
            </div>
            <button
              type="button"
              onClick={() => (activeSearch ? runSearch() : loadDirectory())}
              className="rounded-lg bg-neutral-900 border border-neutral-800 p-1.5 text-neutral-300 hover:bg-neutral-800 transition-colors cursor-pointer"
              title="Refresh"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin text-amber-400' : ''}`} />
            </button>
          </div>
        </div>

        {/* Upload Progress Bar */}
        {uploadPct !== null && (
          <div className="rounded-xl bg-neutral-900 border border-amber-500/30 p-3">
            <div className="flex items-center justify-between text-xs mb-1.5">
              <span className="text-amber-300 font-medium">
                Uploading {uploadCount} file{uploadCount === 1 ? '' : 's'}...
              </span>
              <span className="font-mono text-neutral-300">{uploadPct}%</span>
            </div>
            <div className="h-1.5 w-full rounded-full bg-neutral-800 overflow-hidden">
              <div
                className="h-full bg-amber-400 transition-all duration-150"
                style={{ width: `${uploadPct}%` }}
              />
            </div>
          </div>
        )}

        {/* Active Search Banner */}
        {activeSearch && (
          <div className="flex items-center justify-between rounded-xl bg-amber-500/10 border border-amber-500/25 px-3 py-1.5 text-xs text-amber-200">
            <span>
              Search results for <strong>"{activeSearch}"</strong> ({displayedEntries.length}
              {searchTruncated ? '+' : ''} matches)
            </span>
            <button
              type="button"
              onClick={clearSearch}
              className="text-amber-300 hover:underline font-medium cursor-pointer"
            >
              Clear search
            </button>
          </div>
        )}
      </div>

      {/* Content Area */}
      {error ? (
        <div className="p-8 text-center text-sm text-red-300">{error}</div>
      ) : loading && !listing && !searchResults ? (
        <div className="flex items-center justify-center gap-2 py-16 text-sm text-neutral-400">
          <Loader2 className="h-5 w-5 animate-spin text-amber-400" />
          Loading files...
        </div>
      ) : displayedEntries.length === 0 ? (
        <div className="py-16 text-center space-y-2">
          <Folder className="h-10 w-10 mx-auto text-neutral-700" />
          <p className="text-sm text-neutral-400">
            {activeSearch
              ? `No files matching "${activeSearch}".`
              : isReadOnly
                ? 'This folder is empty.'
                : 'This folder is empty. Drop files here to upload.'}
          </p>
        </div>
      ) : viewMode === 'list' ? (
        <div className="overflow-x-auto">
          <table className="w-full text-left border-collapse">
            <thead>
              <tr className="border-b border-neutral-800/80 text-[11px] uppercase tracking-wider text-neutral-500 bg-neutral-950/30">
                <th className="py-2.5 pl-4 pr-2 font-medium">
                  <button type="button" onClick={() => toggleSort('name')} className="hover:text-neutral-200 cursor-pointer">
                    Name
                  </button>
                </th>
                <th className="py-2.5 px-3 font-medium hidden sm:table-cell w-28">
                  <button type="button" onClick={() => toggleSort('size')} className="hover:text-neutral-200 cursor-pointer">
                    Size
                  </button>
                </th>
                <th className="py-2.5 px-3 font-medium hidden md:table-cell w-44">
                  <button type="button" onClick={() => toggleSort('mtime')} className="hover:text-neutral-200 cursor-pointer">
                    Modified
                  </button>
                </th>
                <th className="py-2.5 pl-2 pr-4 font-medium text-right w-32">Actions</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-neutral-800/50 text-sm">
              {!activeSearch && listing?.parent !== null && listing?.parent !== undefined && (
                <tr
                  onClick={() => setCurrentPath(listing.parent || '')}
                  className="hover:bg-neutral-800/40 cursor-pointer transition-colors"
                >
                  <td className="py-2.5 pl-4 pr-2 text-neutral-400 font-medium" colSpan={4}>
                    <div className="flex items-center gap-3">
                      <Folder className="h-4 w-4 text-neutral-500" />
                      <span>..</span>
                    </div>
                  </td>
                </tr>
              )}

              {displayedEntries.map((entry) => (
                <tr
                  key={entry.path}
                  onClick={() => openEntry(entry)}
                  className="group hover:bg-neutral-800/45 cursor-pointer transition-colors"
                >
                  <td className="py-2.5 pl-4 pr-2 max-w-[260px] sm:max-w-md lg:max-w-xl">
                    <div className="flex items-center gap-3 min-w-0">
                      <EntryIcon category={entry.category} className="h-4 w-4 shrink-0" />
                      <div className="min-w-0">
                        <p className="truncate text-neutral-200 group-hover:text-white font-medium">
                          {entry.name}
                        </p>
                        {activeSearch && entry.path !== entry.name && (
                          <p className="truncate text-[11px] text-neutral-500 font-mono">/{entry.path}</p>
                        )}
                      </div>
                    </div>
                  </td>
                  <td className="py-2.5 px-3 text-xs text-neutral-400 hidden sm:table-cell whitespace-nowrap font-mono">
                    {entry.is_dir ? '—' : formatBytes(entry.size)}
                  </td>
                  <td className="py-2.5 px-3 text-xs text-neutral-500 hidden md:table-cell whitespace-nowrap">
                    {formatDate(entry.mtime)}
                  </td>
                  <td className="py-2.5 pl-2 pr-4 text-right whitespace-nowrap" onClick={(e) => e.stopPropagation()}>
                    <div className="inline-flex items-center gap-1">
                      <a
                        href={getDownloadUrl(drive.drive_id, entry.path)}
                        download={entry.is_dir ? `${entry.name}.zip` : entry.name}
                        className="rounded-lg p-1.5 text-neutral-400 hover:bg-neutral-700/80 hover:text-amber-300 transition-colors"
                        title={entry.is_dir ? 'Download folder as ZIP' : 'Download file'}
                      >
                        <Download className="h-4 w-4" />
                      </a>
                      {!isReadOnly && (
                        <>
                          <button
                            type="button"
                            onClick={() => {
                              setRenameTarget(entry);
                              setRenameName(entry.name);
                            }}
                            className="rounded-lg p-1.5 text-neutral-400 hover:bg-neutral-700/80 hover:text-sky-300 transition-colors cursor-pointer"
                            title="Rename"
                          >
                            <Pencil className="h-4 w-4" />
                          </button>
                          <button
                            type="button"
                            onClick={() => setDeleteTarget(entry)}
                            className="rounded-lg p-1.5 text-neutral-400 hover:bg-red-500/20 hover:text-red-300 transition-colors cursor-pointer"
                            title="Delete"
                          >
                            <Trash2 className="h-4 w-4" />
                          </button>
                        </>
                      )}
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <div className="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 gap-3 p-4">
          {displayedEntries.map((entry) => {
            const showThumb = entry.category === 'image' && !failedThumbs[entry.path];
            return (
              <div
                key={entry.path}
                onClick={() => openEntry(entry)}
                className="group relative flex flex-col justify-between rounded-xl border border-neutral-800/80 bg-neutral-900/70 hover:bg-neutral-800/70 hover:border-neutral-700 p-3 cursor-pointer transition-all overflow-hidden"
              >
                {showThumb ? (
                  <div className="relative mb-2.5 aspect-square w-full overflow-hidden rounded-lg bg-neutral-950 border border-neutral-800/70">
                    <img
                      src={getStreamUrl(drive.drive_id, entry.path)}
                      alt={entry.name}
                      loading="lazy"
                      onError={() => setFailedThumbs((prev) => ({ ...prev, [entry.path]: true }))}
                      className="h-full w-full object-cover transition-transform duration-200 group-hover:scale-105"
                    />
                    <div
                      className="absolute top-1.5 right-1.5 flex items-center gap-0.5 rounded-lg bg-black/65 backdrop-blur-sm p-0.5 opacity-90 sm:opacity-0 sm:group-hover:opacity-100 transition-opacity"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <a
                        href={getDownloadUrl(drive.drive_id, entry.path)}
                        download={entry.name}
                        className="rounded p-1 text-neutral-200 hover:text-amber-300 hover:bg-white/10"
                        title="Download"
                      >
                        <Download className="h-3.5 w-3.5" />
                      </a>
                      {!isReadOnly && (
                        <button
                          type="button"
                          onClick={() => setDeleteTarget(entry)}
                          className="rounded p-1 text-neutral-200 hover:text-red-300 hover:bg-red-500/25 cursor-pointer"
                          title="Delete"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                    </div>
                  </div>
                ) : (
                  <div className="flex items-start justify-between gap-2 mb-3">
                    <EntryIcon category={entry.category} className="h-8 w-8" />
                    <div
                      className="flex items-center gap-0.5 opacity-80 sm:opacity-0 sm:group-hover:opacity-100 transition-opacity"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <a
                        href={getDownloadUrl(drive.drive_id, entry.path)}
                        download={entry.is_dir ? `${entry.name}.zip` : entry.name}
                        className="rounded p-1 text-neutral-400 hover:text-amber-300 hover:bg-neutral-700"
                        title="Download"
                      >
                        <Download className="h-3.5 w-3.5" />
                      </a>
                      {!isReadOnly && (
                        <button
                          type="button"
                          onClick={() => setDeleteTarget(entry)}
                          className="rounded p-1 text-neutral-400 hover:text-red-300 hover:bg-red-500/20 cursor-pointer"
                          title="Delete"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                    </div>
                  </div>
                )}
                <div>
                  <p className="text-xs font-medium text-neutral-200 line-clamp-2 break-words">{entry.name}</p>
                  <p className="mt-1 text-[11px] text-neutral-500 font-mono">
                    {entry.is_dir ? 'Folder' : formatBytes(entry.size)}
                  </p>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Footer count bar */}
      {listing && !activeSearch && (
        <div className="flex items-center justify-between px-4 py-2 border-t border-neutral-800/80 bg-neutral-950/30 text-xs text-neutral-500">
          <span>
            {listing.folders_count} folder{listing.folders_count === 1 ? '' : 's'} • {listing.files_count} file
            {listing.files_count === 1 ? '' : 's'}
          </span>
          <span className="hidden sm:inline">
            {isReadOnly
              ? 'Read-only mode — browsing, preview & downloads enabled'
              : 'Tip: Drag & drop files anywhere to upload'}
          </span>
        </div>
      )}

      {/* Full-screen In-App Photo Viewer */}
      {photoViewerIndex !== null && imageEntries.length > 0 && (
        <PhotoViewer
          driveId={drive.drive_id}
          images={imageEntries}
          initialIndex={photoViewerIndex}
          onClose={() => setPhotoViewerIndex(null)}
        />
      )}

      {/* Media/Text Preview Modal */}
      {previewEntry && (
        <PreviewModal driveId={drive.drive_id} entry={previewEntry} onClose={() => setPreviewEntry(null)} />
      )}

      {/* New Folder Modal */}
      {mkdirOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 backdrop-blur-sm p-4"
          onClick={() => setMkdirOpen(false)}
        >
          <form
            onSubmit={handleCreateFolder}
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-2xl bg-neutral-900 border border-neutral-800 p-5 space-y-4 shadow-2xl"
          >
            <h3 className="text-base font-semibold text-neutral-100">Create New Folder</h3>
            <input
              type="text"
              autoFocus
              value={newFolderName}
              onChange={(e) => setNewFolderName(e.target.value)}
              placeholder="Folder name"
              className="w-full rounded-xl bg-neutral-950 border border-neutral-700 px-3.5 py-2.5 text-sm text-neutral-100 focus:border-amber-500 focus:outline-none"
            />
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setMkdirOpen(false)}
                className="rounded-xl px-4 py-2 text-xs font-medium text-neutral-300 hover:bg-neutral-800 cursor-pointer"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={mutating || !newFolderName.trim()}
                className="rounded-xl bg-amber-500 hover:bg-amber-400 px-4 py-2 text-xs font-semibold text-neutral-950 disabled:opacity-50 cursor-pointer"
              >
                Create
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Rename Modal */}
      {renameTarget && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 backdrop-blur-sm p-4"
          onClick={() => setRenameTarget(null)}
        >
          <form
            onSubmit={handleRename}
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-2xl bg-neutral-900 border border-neutral-800 p-5 space-y-4 shadow-2xl"
          >
            <h3 className="text-base font-semibold text-neutral-100">Rename</h3>
            <input
              type="text"
              autoFocus
              value={renameName}
              onChange={(e) => setRenameName(e.target.value)}
              className="w-full rounded-xl bg-neutral-950 border border-neutral-700 px-3.5 py-2.5 text-sm text-neutral-100 focus:border-amber-500 focus:outline-none"
            />
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setRenameTarget(null)}
                className="rounded-xl px-4 py-2 text-xs font-medium text-neutral-300 hover:bg-neutral-800 cursor-pointer"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={mutating || !renameName.trim()}
                className="rounded-xl bg-amber-500 hover:bg-amber-400 px-4 py-2 text-xs font-semibold text-neutral-950 disabled:opacity-50 cursor-pointer"
              >
                Save Name
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Delete Confirmation Modal */}
      {deleteTarget && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 backdrop-blur-sm p-4"
          onClick={() => setDeleteTarget(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-2xl bg-neutral-900 border border-red-500/30 p-5 space-y-4 shadow-2xl"
          >
            <h3 className="text-base font-semibold text-red-300">
              Delete {deleteTarget.is_dir ? 'Folder' : 'File'}?
            </h3>
            <p className="text-sm text-neutral-300 break-words">
              Permanently delete <strong className="text-white">{deleteTarget.name}</strong>
              {deleteTarget.is_dir ? ' and everything inside it' : ''}? This cannot be undone.
            </p>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setDeleteTarget(null)}
                className="rounded-xl px-4 py-2 text-xs font-medium text-neutral-300 hover:bg-neutral-800 cursor-pointer"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={mutating}
                onClick={handleDelete}
                className="rounded-xl bg-red-600 hover:bg-red-500 px-4 py-2 text-xs font-semibold text-white disabled:opacity-50 cursor-pointer"
              >
                {mutating ? 'Deleting...' : 'Delete Permanently'}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
