// File type classification: label shown in the "Tipo" column + icon colors.

const GROUPS = {
  pdf: { label: 'Documento PDF', color: '#ff5d6c', exts: ['pdf'] },
  word: { label: 'Documento Word', color: '#4c8dff', exts: ['doc', 'docx', 'odt', 'rtf'] },
  excel: { label: 'Foglio di calcolo', color: '#2fbf71', exts: ['xls', 'xlsx', 'xlsm', 'ods', 'csv', 'tsv'] },
  ppt: { label: 'Presentazione', color: '#ff8a3d', exts: ['ppt', 'pptx', 'odp', 'key'] },
  text: { label: 'Testo', color: '#9aa6bd', exts: ['txt', 'md', 'log', 'ini', 'cfg', 'conf', 'nfo'] },
  image: { label: 'Immagine', color: '#b77cff', exts: ['png', 'jpg', 'jpeg', 'gif', 'bmp', 'webp', 'svg', 'tif', 'tiff', 'heic', 'ico', 'psd', 'raw'] },
  video: { label: 'Video', color: '#ff5fa2', exts: ['mp4', 'mkv', 'mov', 'avi', 'wmv', 'webm', 'm4v', 'flv'] },
  audio: { label: 'Audio', color: '#2fd3c4', exts: ['mp3', 'wav', 'flac', 'aac', 'ogg', 'm4a', 'wma'] },
  archive: { label: 'Archivio', color: '#f2b54a', exts: ['zip', 'rar', '7z', 'tar', 'gz', 'bz2', 'xz', 'cab', 'iso'] },
  code: {
    label: 'Codice sorgente',
    color: '#5cb8ff',
    exts: ['js', 'ts', 'jsx', 'tsx', 'vue', 'py', 'rs', 'go', 'java', 'cs', 'c', 'cpp', 'h', 'hpp', 'php', 'rb', 'kt', 'swift', 'sql', 'json', 'xml', 'yaml', 'yml', 'toml', 'html', 'css', 'scss', 'sh', 'ps1', 'bat', 'cmd'],
  },
  exe: { label: 'Applicazione', color: '#8e9bb5', exts: ['exe', 'msi', 'dll', 'appx', 'msix', 'apk'] },
  db: { label: 'Database', color: '#e6a23c', exts: ['db', 'sqlite', 'mdb', 'accdb', 'bak'] },
  mail: { label: 'Messaggio', color: '#6d8bff', exts: ['eml', 'msg', 'pst', 'ost'] },
  cad: { label: 'Disegno CAD', color: '#ff7d5c', exts: ['dwg', 'dxf', 'stl', 'step', 'stp', 'obj'] },
}

const BY_EXT = new Map()
for (const [key, g] of Object.entries(GROUPS)) for (const e of g.exts) BY_EXT.set(e, { key, ...g })

export function extOf(name = '') {
  const i = name.lastIndexOf('.')
  return i > 0 ? name.slice(i + 1).toLowerCase() : ''
}

/** { key, label, color, ext } for an item */
export function fileType(name, kind) {
  if (kind === 'dir') return { key: 'dir', label: 'Cartella', color: '#f5c451', ext: '' }
  const ext = extOf(name)
  const g = BY_EXT.get(ext)
  if (g) return { key: g.key, label: g.label, color: g.color, ext }
  return { key: 'file', label: ext ? `File ${ext.toUpperCase()}` : 'File', color: '#8a93a6', ext }
}
