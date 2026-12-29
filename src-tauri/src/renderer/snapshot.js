/**
 * Converts the current document into HTML that looks the same without scripts.
 *
 * The page is thrown away afterwards, therefore it can be changed directly. The
 * result is a JSON text, because not every web view returns objects reliably.
 */
(() => {
  'use strict';
  try {
    // Documents and all open shadow roots, which contain the content of web
    // components.
    const roots = [document];
    for (const root of roots) {
      for (const element of root.querySelectorAll('*')) {
        if (element.shadowRoot) roots.push(element.shadowRoot);
      }
    }
    const rulesOf = (sheet) => [...sheet.cssRules].map(({ cssText }) => cssText).join('\n');

    for (const root of roots) {
      // Style libraries add rules without changing the text of the element.
      for (const style of root.querySelectorAll('style')) {
        try {
          const parsed = new CSSStyleSheet();
          parsed.replaceSync(style.textContent);
          if (style.sheet && style.sheet.cssRules.length !== parsed.cssRules.length) {
            style.textContent = rulesOf(style.sheet);
          }
        } catch {
          // Keep the text as it is.
        }
      }
      // Style sheets that exist in memory only.
      for (const sheet of root.adoptedStyleSheets ?? []) {
        const style = document.createElement('style');
        style.textContent = rulesOf(sheet);
        (root.head ?? root).append(style);
      }
      // Drawings are not part of the HTML.
      for (const canvas of root.querySelectorAll('canvas')) {
        try {
          const image = document.createElement('img');
          for (const { name, value } of canvas.attributes) image.setAttribute(name, value);
          image.src = canvas.toDataURL();
          canvas.replaceWith(image);
        } catch {
          // Drawings with images from other servers cannot be read.
        }
      }
      // The scripts have done their work. Data blocks (JSON) do no harm.
      for (const script of root.querySelectorAll('script')) {
        if (!/json/i.test(script.type)) script.remove();
      }
      const obsolete =
        'noscript, link[rel="modulepreload"], link[rel="preload"][as="script"], ' +
        'meta[http-equiv="content-security-policy" i], meta[http-equiv="refresh" i]';
      for (const element of root.querySelectorAll(obsolete)) element.remove();
      // Handlers would call functions that do not exist any more.
      for (const element of root.querySelectorAll('*')) {
        for (const name of element.getAttributeNames()) {
          if (name.startsWith('on')) element.removeAttribute(name);
        }
      }
    }

    const page = document.documentElement;
    const [, ...shadowRoots] = roots;
    // Older web views do not know `getHTML`; web components are missing then.
    const inner = page.getHTML ? page.getHTML({ shadowRoots }) : page.innerHTML;
    const [tag] = page.cloneNode(false).outerHTML.split('</html>');
    const doctype = document.doctype ? '<!DOCTYPE html>' : '';
    const html = `${doctype}${tag}${inner}</html>`;
    return JSON.stringify({ url: location.href, html });
  } catch (error) {
    return JSON.stringify({ error: String(error) });
  }
})();
