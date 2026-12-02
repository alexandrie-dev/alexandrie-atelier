import { createRoot } from 'react-dom/client';
import { useState } from 'react';
import { HtmlDocument } from '../src/t3-entry/preview/HtmlDocument';
import { continueFromQuickViewFileLink } from '../src/t3-entry/hoh-screens/quick-view-store';

declare global {
  interface Window {
    __previewMode: 'expired' | 'limit' | 'success';
    __previewCalls: number;
    __quickViewEvents: string[];
  }
}

window.__previewMode = 'expired';
window.__previewCalls = 0;
window.__quickViewEvents = [];
Object.assign(window, {
  __TAURI_INTERNALS__: {
    invoke: async (command: string) => {
      if (command !== 'preview_html') throw new Error(`unexpected command: ${command}`);
      window.__previewCalls += 1;
      if (window.__previewMode === 'limit') throw new Error('HTML preview unavailable: HTML file is larger than 2 MiB.');
      if (window.__previewMode === 'expired') return `hoh-preview://localhost/${'a'.repeat(48)}`;
      return `hoh-preview://localhost/${'b'.repeat(48)}`;
    },
  },
});

function Fixture() {
  const [mode, setMode] = useState(window.__previewMode);
  const setPreviewMode = (next: Window['__previewMode']) => {
    window.__previewMode = next;
    setMode(next);
  };
  return <main>
    <h1>Preview fixture</h1>
    <button type="button" onClick={() => setPreviewMode('expired')}>Expire preview</button>
    <button type="button" onClick={() => setPreviewMode('limit')}>Use oversized HTML</button>
    <button type="button" onClick={() => setPreviewMode('success')}>Restore preview</button>
    <output data-preview-mode>{mode}</output>
    <HtmlDocument
      sessionId="synthetic-session"
      path="reports/result.html"
      title="result.html"
      autoOpen
      openSource={() => window.__quickViewEvents.push('source')}
      file={(open, openSource) => <span>
        <button type="button" onClick={open}>Open HTML preview</button>
        <button type="button" onClick={openSource}>Open source in Files</button>
      </span>}
    />
    <section data-quick-view>
      <div role="status" data-quick-view-events>{window.__quickViewEvents.join(',')}</div>
      <div onClickCapture={(event) => continueFromQuickViewFileLink(event.target, () => {
        window.__quickViewEvents.push('full-chat');
        setMode((current) => current);
      })}>
        <a className="chat-markdown-file-link" href="#selected-file" onClick={() => window.__quickViewEvents.push('selected-file')}>
          Open reports/result.html
        </a>
      </div>
    </section>
    <figure>
      <img id="synthetic-image" alt="Synthetic image revision" src="/synthetic.png?revision=0" />
      <button type="button" onClick={() => {
        const image = document.getElementById('synthetic-image') as HTMLImageElement;
        const revision = Number(new URL(image.src).searchParams.get('revision') ?? '0') + 1;
        image.src = `/synthetic.png?revision=${revision}`;
      }}>Refresh selected image</button>
    </figure>
  </main>;
}

createRoot(document.getElementById('root')!).render(<Fixture />);
