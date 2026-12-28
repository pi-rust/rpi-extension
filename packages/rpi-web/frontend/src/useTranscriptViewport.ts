import { useCallback, useLayoutEffect, useRef, type RefObject } from "react";

/** Keep a visible row fixed while older rows or late image sizes change above it. */
export function useTranscriptViewport(
  transcript: RefObject<HTMLDivElement | null>,
  following: RefObject<boolean>,
  revision: string,
  ready: boolean,
  content: unknown,
  status: string,
) {
  const anchor = useRef<{ element: HTMLElement; offset: number } | null>(null);
  const latest = useRef({ transcript, following });
  latest.current = { transcript, following };

  const remember = useCallback(() => {
    const node = latest.current.transcript.current;
    if (!node || latest.current.following.current) {
      anchor.current = null;
      return;
    }
    const top = node.getBoundingClientRect().top;
    const rows = node.querySelectorAll<HTMLElement>("[data-transcript-row]");
    // Rows are in document order; avoid measuring every loaded row on each scroll.
    let left = 0;
    let right = rows.length;
    while (left < right) {
      const middle = (left + right) >>> 1;
      if (rows[middle].getBoundingClientRect().bottom <= top + 1)
        left = middle + 1;
      else right = middle;
    }
    const element = rows[left];
    anchor.current = element
      ? { element, offset: element.getBoundingClientRect().top - top }
      : null;
  }, []);

  const restore = useCallback(() => {
    const node = latest.current.transcript.current;
    if (!node) return;
    if (latest.current.following.current) {
      anchor.current = null;
      node.scrollTop = node.scrollHeight - node.clientHeight;
      return;
    }
    const saved = anchor.current;
    if (!saved || !node.contains(saved.element)) return;
    const delta =
      saved.element.getBoundingClientRect().top -
      node.getBoundingClientRect().top -
      saved.offset;
    if (Math.abs(delta) > 0.5) node.scrollTop += delta;
  }, []);

  useLayoutEffect(() => {
    anchor.current = null;
  }, [revision]);

  useLayoutEffect(restore, [restore, content, status]);

  useLayoutEffect(() => {
    const node = latest.current.transcript.current;
    const list = node?.querySelector(".message-list");
    if (!ready || !node || !list) return;
    // Prepending, images and composer panels can all change the visible tail.
    const observer = new ResizeObserver(restore);
    observer.observe(list);
    observer.observe(node);
    return () => observer.disconnect();
  }, [restore, revision, ready]);

  return remember;
}
