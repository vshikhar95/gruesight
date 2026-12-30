// SPDX-License-Identifier: Apache-2.0
// Module resolution for the adapter. The game rolls its monsters' health and attacks when its modules load, so
// every reset needs its own copy of them: a `?run=N` on the importing file is passed on to what it imports.
import { pathToFileURL } from "node:url";

let immer;
export function initialize(data) {
  immer = pathToFileURL(data.immer).href;
}

export async function resolve(specifier, context, next) {
  if (specifier === "immer") return { url: immer, format: "module", shortCircuit: true };
  const found = await next(specifier, context);
  const run = context.parentURL && new URL(context.parentURL).searchParams.get("run");
  if (!run || !found.url.startsWith("file:") || !found.url.includes("/src/")) return found;
  const url = new URL(found.url);
  url.searchParams.set("run", run);
  return { ...found, url: url.href };
}
