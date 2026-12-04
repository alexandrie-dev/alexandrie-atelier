import { invoke } from '@tauri-apps/api/core';
import {
  HTML_RENDER_MAX_FIT_HEIGHT,
  HTML_RENDER_MIN_HEIGHT,
  htmlRenderThemeMessage,
  readHtmlRenderContentHeight,
} from '@t3tools/shared/htmlRender';
import { T, useGT } from 'gt-react';
import { FileCodeIcon, Maximize2Icon, Minimize2Icon, RotateCwIcon, XIcon } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { Button } from '~/components/ui/button';
import { useHtmlRenderTheme } from '~/hooks/useHtmlRenderTheme';
import './html-document.css';

interface Props {
  sessionId: string;
  path: string;
  title: string;
  autoOpen: boolean;
  openSource?: (() => void) | undefined;
  file?: ((openPreview: () => void, openSource?: () => void) => ReactNode) | undefined;
}

export function HtmlDocument({ sessionId, path, title, autoOpen, openSource, file }: Props) {
  const gt = useGT();
  const theme = useHtmlRenderTheme();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expired, setExpired] = useState(false);
  const [busy, setBusy] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [contentHeight, setContentHeight] = useState<number>();
  const preview = useRef<HTMLSpanElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const expandButton = useRef<HTMLButtonElement>(null);
  const request = useRef(0);
  const openAutomatically = useRef(true);
  const sizeLimit = error !== null && /larger than 2 MiB|preview limit/i.test(error);
  const fullscreenAvailable = typeof HTMLElement.prototype.showPopover === 'function';

  useEffect(() => () => { request.current++; }, []);

  useLayoutEffect(() => {
    const onMessage = (event: MessageEvent) => {
      const fromPreview = event.source === frame.current?.contentWindow && event.origin === 'null';
      if (!fromPreview) return;
      if (event.data === 'hoh-preview-unavailable') {
        setExpired(true);
        return;
      }
      if (expanded && event.data === 'hoh-preview-escape') {
        preview.current?.hidePopover();
        return;
      }
      const height = readHtmlRenderContentHeight(event.data);
      if (height !== undefined) setContentHeight(height);
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [expanded]);

  useLayoutEffect(() => {
    if (expanded) {
      preview.current?.showPopover();
      expandButton.current?.focus({ preventScroll: true });
    }
  }, [expanded]);

  const postTheme = useCallback(() => {
    frame.current?.contentWindow?.postMessage(htmlRenderThemeMessage(theme), '*');
  }, [theme]);
  useEffect(postTheme, [postTheme]);

  const load = useCallback(async () => {
    const current = ++request.current;
    setBusy(true);
    setError(null);
    try {
      const next = await invoke<string>('preview_html', { sessionId, path });
      if (!/^hoh-preview:\/\/localhost\/[0-9a-f]{48}$/.test(next)) throw new Error('Invalid preview address.');
      if (request.current !== current) return;
      setExpired(false);
      setContentHeight(undefined);
      setUrl(next);
    } catch (failure) {
      if (request.current === current) {
        const detail = failure instanceof Error ? failure.message : failure;
        setError(typeof detail === 'string' ? detail : 'The HTML document could not be opened.');
      }
    } finally {
      if (request.current === current) setBusy(false);
    }
  }, [sessionId, path]);

  useEffect(() => {
    if (autoOpen && openAutomatically.current) void load();
  }, [autoOpen, load]);

  const open = () => {
    openAutomatically.current = false;
    if (!url && !busy) void load();
  };
  const dismiss = () => {
    openAutomatically.current = false;
    request.current++;
    setUrl(null);
    setBusy(false);
    setExpired(false);
    setError(null);
    setExpanded(false);
  };
  const expandLabel = expanded ? gt('Exit full screen') : gt('Open full screen');
  const reloadLabel = gt('Reload preview');
  const closeLabel = gt('Close preview');
  const sourceLabel = gt('Open source in Files');
  const height = contentHeight === undefined ? undefined : Math.min(
    HTML_RENDER_MAX_FIT_HEIGHT,
    Math.max(HTML_RENDER_MIN_HEIGHT, Math.ceil(contentHeight)),
  );

  return (
    <span className="hoh-html-document">
      {(!autoOpen || !url) && file?.(open, openSource)}
      {!url && busy && <span className="hoh-html-loading" role="status"><T>Loading HTML…</T></span>}
      {url && (
        <span
          ref={preview}
          className="hoh-html-visual"
          popover={expanded ? 'auto' : undefined}
          role={expanded ? 'dialog' : undefined}
          aria-label={expanded ? title : undefined}
          onToggle={(event) => {
            if (event.newState === 'closed') setExpanded(false);
          }}
        >
          <iframe
            key={url}
            ref={frame}
            title={title}
            src={url}
            sandbox="allow-scripts"
            referrerPolicy="no-referrer"
            className="hoh-html-frame"
            style={{ colorScheme: theme.appearance, height: expanded ? undefined : height }}
            onLoad={postTheme}
          />
          <span className="hoh-html-tools" data-visible={expanded || expired || error !== null || undefined}>
            {autoOpen && openSource && (
              <Button type="button" size="icon-xs" variant="glass" aria-label={sourceLabel} title={sourceLabel} onClick={() => {
                if (expanded) preview.current?.hidePopover();
                openSource();
              }}>
                <FileCodeIcon />
              </Button>
            )}
            <Button type="button" size="icon-xs" variant="glass" aria-label={reloadLabel} title={reloadLabel} disabled={busy} onClick={() => void load()}>
              <RotateCwIcon />
            </Button>
            {fullscreenAvailable && (
              <Button
                ref={expandButton}
                type="button"
                size="icon-xs"
                variant="glass"
                aria-label={expandLabel}
                title={expandLabel}
                aria-expanded={expanded}
                onClick={() => expanded ? preview.current?.hidePopover() : setExpanded(true)}
              >
                {expanded ? <Minimize2Icon /> : <Maximize2Icon />}
              </Button>
            )}
            {file && (
              <Button type="button" size="icon-xs" variant="glass" aria-label={closeLabel} title={closeLabel} onClick={dismiss}>
                <XIcon />
              </Button>
            )}
          </span>
          {expired && (
            <span className="hoh-html-error" role="alert">
              <T>This HTML preview expired. Reload it to open the current file.</T>
            </span>
          )}
          {error && (
            <span className="hoh-html-error" role="alert">{error}</span>
          )}
        </span>
      )}
      {!url && error && (
        <span className="hoh-html-error" role="alert">
          {sizeLimit && <><T>HTML preview is limited to 2 MiB.</T>{' '}</>}
          {error}{' '}
          {sizeLimit && openSource ? (
            <Button size="xs" variant="outline" type="button" onClick={openSource}>{sourceLabel}</Button>
          ) : (
            <Button size="xs" variant="outline" type="button" disabled={busy} onClick={() => void load()}>{reloadLabel}</Button>
          )}
        </span>
      )}
    </span>
  );
}
