import { isHtmlPath } from "@/lib/utils";

const types: Record<string, string> = {
  js: "text/javascript",
  mjs: "text/javascript",
  css: "text/css",
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
  ico: "image/x-icon",
  bmp: "image/bmp",
  avif: "image/avif",
  woff: "font/woff",
  woff2: "font/woff2",
  ttf: "font/ttf",
  otf: "font/otf",
};

export function relativeFile(root: string, from: string, ref: string) {
  if (!ref || /^[#/?\\]|^[a-z][\w+.-]*:/i.test(ref.trim())) return;
  try {
    const base = from.split("/").map(encodeURIComponent).join("/");
    const url = new URL(ref, `https://preview.invalid/${base}`);
    const path = decodeURIComponent(url.pathname.slice(1));
    if (
      url.hostname !== "preview.invalid" ||
      /\\|\0/.test(path) ||
      path.split("/").includes("..")
    )
      return;
    if (!path.startsWith(`${root.replace(/\/$/, "")}/`)) return;
    return path;
  } catch {
    return;
  }
}

function dataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

export async function renderHtml(
  root: string,
  path: string,
  read: (path: string) => Promise<Blob>,
) {
  const html = await (await read(path)).text();
  // Parse in a detached document so resource requests never run in the host.
  const doc = document.implementation.createHTMLDocument();
  doc.documentElement.innerHTML = html;
  const links: string[] = [];
  for (const a of doc.querySelectorAll("a[href]")) {
    const href = a.getAttribute("href") ?? "";
    if (href.startsWith("#")) continue;
    a.removeAttribute("href");
    const target = relativeFile(root, path, href);
    if (!target || !isHtmlPath(target)) continue;
    a.setAttribute("href", "#");
    a.setAttribute("data-preview", String(links.push(target) - 1));
    a.removeAttribute("target");
  }
  const cache = new Map<string, Promise<string>>();
  function asset(
    from: string,
    ref: string,
    allowCss = true,
  ): Promise<string> | string {
    const file = relativeFile(root, from, ref);
    if (!file) return ref;
    const type = types[file.split(".").pop()?.toLowerCase() ?? ""];
    if (!type || (!allowCss && type === "text/css")) return ref;
    let pending = cache.get(file);
    if (!pending) {
      pending = read(file)
        .then(async (blob) => {
          if (type === "text/css") {
            const css = await styles(file, await blob.text());
            return dataUrl(new Blob([css], { type }));
          }
          return dataUrl(blob.slice(0, blob.size, type));
        })
        .catch(() => ref);
      cache.set(file, pending);
    }
    return pending;
  }
  async function styles(from: string, css: string) {
    const pattern = /url\(\s*(['"]?)([^'")]+)\1\s*\)/gi;
    const urls = await Promise.all(
      Array.from(css.matchAll(pattern), (m) => asset(from, m[2].trim(), false)),
    );
    let i = 0;
    return css.replace(pattern, () => `url("${urls[i++]}")`);
  }
  await Promise.all(
    Array.from(
      doc.querySelectorAll(
        'script[src],img[src],link[rel="stylesheet"],style,[style]',
      ),
      async (el) => {
        const attr = el.localName === "link" ? "href" : "src";
        const ref = el.getAttribute(attr);
        if (ref) el.setAttribute(attr, await asset(path, ref));
        if (el.localName === "style")
          el.textContent = await styles(path, el.textContent ?? "");
        const style = el.getAttribute("style");
        if (style) el.setAttribute("style", await styles(path, style));
      },
    ),
  );
  const guard = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline' data:; img-src data:; font-src data:; base-uri 'none'; form-action 'none'">
<script>document.addEventListener("click", e => {
  const a = e.target.closest("a[data-preview]");
  if (!a || e.defaultPrevented) return;
  e.preventDefault();
  parent.postMessage({previewLink: Number(a.dataset.preview)}, "*");
});</script>`;
  doc.head.insertAdjacentHTML("afterbegin", guard);
  return { src: `<!doctype html>${doc.documentElement.outerHTML}`, links };
}
