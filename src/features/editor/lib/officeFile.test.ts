import { describe, expect, it } from "vitest";
import {
  classifyOfficePath,
  formatOfficeFileSize,
  formatOfficeModifiedTime,
  isOfficePath,
  officeFileName,
} from "./officeFile";

describe("classifyOfficePath", () => {
  it("classifies word, excel, and powerpoint files case-insensitively", () => {
    expect(classifyOfficePath("/docs/report.DOCX")).toEqual({
      kind: "word",
      label: "Word Document",
      extension: "docx",
    });
    expect(classifyOfficePath("C:\\work\\budget.xlsx")).toEqual({
      kind: "excel",
      label: "Excel Spreadsheet",
      extension: "xlsx",
    });
    expect(classifyOfficePath("/slides/demo.pptx")).toEqual({
      kind: "powerpoint",
      label: "PowerPoint Presentation",
      extension: "pptx",
    });
    expect(classifyOfficePath("/docs/notes.wps")?.kind).toBe("word");
    expect(classifyOfficePath("/docs/sheet.et")?.kind).toBe("excel");
    expect(classifyOfficePath("/docs/deck.dps")?.kind).toBe("powerpoint");
  });

  it("ignores non-office files and dotfiles without extensions", () => {
    expect(classifyOfficePath("/docs/README.md")).toBeNull();
    expect(classifyOfficePath("/docs/.docx")).toBeNull();
    expect(classifyOfficePath("/docs/archive.tar.gz")).toBeNull();
    expect(isOfficePath("/docs/report.docx")).toBe(true);
    expect(isOfficePath("/docs/report.pdf")).toBe(false);
  });
});

describe("officeFileName", () => {
  it("extracts basename for both unix and windows paths", () => {
    expect(officeFileName("/a/b/quarterly.xlsx")).toBe("quarterly.xlsx");
    expect(officeFileName("C:\\Users\\demo\\slides.pptx")).toBe("slides.pptx");
  });
});

describe("formatOfficeFileSize", () => {
  it("formats bytes across units", () => {
    expect(formatOfficeFileSize(512)).toBe("512 B");
    expect(formatOfficeFileSize(1536)).toBe("1.5 KB");
    expect(formatOfficeFileSize(2.5 * 1024 * 1024)).toBe("2.50 MB");
    expect(formatOfficeFileSize(1.5 * 1024 * 1024 * 1024)).toBe("1.50 GB");
    expect(formatOfficeFileSize(-1)).toBe("--");
  });
});

describe("formatOfficeModifiedTime", () => {
  it("formats valid timestamps and handles empty values", () => {
    const sample = new Date(2026, 11, 8, 9, 5).getTime();
    expect(formatOfficeModifiedTime(sample)).toBe("2026-12-08 09:05");
    expect(formatOfficeModifiedTime(0)).toBe("--");
    expect(formatOfficeModifiedTime(Number.NaN)).toBe("--");
  });
});
