export type OfficeKind = "word" | "excel" | "powerpoint";

export type OfficeFileInfo = {
  kind: OfficeKind;
  label: string;
  extension: string;
};

const OFFICE_EXTENSIONS: Record<string, { kind: OfficeKind; label: string }> = {
  doc: { kind: "word", label: "Word Document" },
  docx: { kind: "word", label: "Word Document" },
  docm: { kind: "word", label: "Word Document" },
  dotx: { kind: "word", label: "Word Template" },
  rtf: { kind: "word", label: "Rich Text Document" },
  odt: { kind: "word", label: "OpenDocument Text" },
  wps: { kind: "word", label: "WPS Document" },
  xls: { kind: "excel", label: "Excel Spreadsheet" },
  xlsx: { kind: "excel", label: "Excel Spreadsheet" },
  xlsm: { kind: "excel", label: "Excel Spreadsheet" },
  xlsb: { kind: "excel", label: "Excel Spreadsheet" },
  ods: { kind: "excel", label: "OpenDocument Spreadsheet" },
  et: { kind: "excel", label: "WPS Spreadsheet" },
  ppt: { kind: "powerpoint", label: "PowerPoint Presentation" },
  pptx: { kind: "powerpoint", label: "PowerPoint Presentation" },
  pptm: { kind: "powerpoint", label: "PowerPoint Presentation" },
  ppsx: { kind: "powerpoint", label: "PowerPoint Show" },
  odp: { kind: "powerpoint", label: "OpenDocument Presentation" },
  dps: { kind: "powerpoint", label: "WPS Presentation" },
};

export function officeFileName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

export function classifyOfficePath(path: string): OfficeFileInfo | null {
  const name = officeFileName(path);
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return null;
  const extension = name.slice(dot + 1).toLowerCase();
  const match = OFFICE_EXTENSIONS[extension];
  if (!match) return null;
  return {
    kind: match.kind,
    label: match.label,
    extension,
  };
}

export function isOfficePath(path: string): boolean {
  return classifyOfficePath(path) !== null;
}

export function formatOfficeFileSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "--";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
  }
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

export function formatOfficeModifiedTime(mtimeMs: number): string {
  if (!Number.isFinite(mtimeMs) || mtimeMs <= 0) return "--";
  const d = new Date(mtimeMs);
  if (Number.isNaN(d.getTime())) return "--";
  const year = d.getFullYear();
  const month = pad2(d.getMonth() + 1);
  const day = pad2(d.getDate());
  const hours = pad2(d.getHours());
  const minutes = pad2(d.getMinutes());
  return `${year}-${month}-${day} ${hours}:${minutes}`;
}
