// Node loader hook: records the order in which src/ modules start evaluating (registration order = rule order).
export async function load(url, context, nextLoad) {
  const r = await nextLoad(url, context);
  if (url.includes("/src/") && !url.includes("/node_modules/") && r.format === "module" && r.source != null) {
    const src = typeof r.source === "string" ? r.source : new TextDecoder().decode(r.source);
    return { ...r, source: `(globalThis.__evalOrder ??= []).push(${JSON.stringify(url)});\n${src}` };
  }
  return r;
}
