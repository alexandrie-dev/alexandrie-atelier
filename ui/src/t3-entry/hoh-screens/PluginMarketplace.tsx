import { ArrowLeft, ArrowUpRight, Check, ChevronDown, Download, RefreshCw } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import { usePrimaryEnvironment } from '~/state/environments';
import { externalUiError, installMarketplacePlugin, useExternalUiCatalog } from './external-ui-sdk';
import listings from './marketplace/official.json';
import cabinetCover from './marketplace/cabinet.webp';
import carouselCover from './marketplace/carousel.webp';
import cabinetReadme from './marketplace/cabinet.md?raw';
import carouselReadme from './marketplace/carousel.md?raw';
import { pages } from './pages';
import './plugin-marketplace.css';

const repository = 'https://github.com/alexandrie-dev/ah-plugins';
const covers: Record<string, string> = { cabinet: cabinetCover, carousel: carouselCover };
const readmes: Record<string, string> = { cabinet: cabinetReadme, carousel: carouselReadme };

export function PluginMarketplace() {
  const { desktop, catalog } = useExternalUiCatalog();
  const platform = usePrimaryEnvironment()?.serverConfig?.environment.platform.os;
  const [pending, setPending] = useState<string | null>(null);
  const [failure, setFailure] = useState<{ id: string; message: string } | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus(); }, []);
  if (!desktop) return null;
  const supported = platform === 'linux' || (platform === undefined && catalog !== null);

  const install = async (id: string, installedDigest?: string) => {
    setPending(id);
    setFailure(null);
    try {
      await installMarketplacePlugin(id, installedDigest);
    } catch (error) {
      setFailure({
        id,
        message: externalUiError(error, installedDigest
          ? 'The plugin could not be updated. Try again.'
          : 'The plugin could not be installed. Try again.'),
      });
    } finally {
      setPending(null);
    }
  };

  return (
    <main className="hoh-plugins hoh-marketplace" aria-labelledby="hoh-marketplace-heading">
      <button className="hoh-plugin-back" type="button" onClick={() => pages.open('plugins')}>
        <ArrowLeft aria-hidden="true" /> Installed plugins
      </button>
      <header className="hoh-plugins__catalog-header">
        <h1 className="hoh-plugins__title" id="hoh-marketplace-heading" tabIndex={-1} ref={heading}>Marketplace</h1>
        <a className="hoh-marketplace__source" href={repository} target="_blank" rel="noopener noreferrer">
          Official plugins <ArrowUpRight aria-hidden="true" />
        </a>
      </header>
      {platform && !supported ? <p className="hoh-marketplace__notice">Installation is available in Atelier for Linux.</p> : null}
      <div className="hoh-marketplace__grid">
        {listings.map(plugin => {
          const installed = catalog?.packages.find(item => item.id === plugin.id);
          const matches = installed?.version === plugin.version && installed.digest === plugin.digest;
          const occupied = !!installed || catalog?.rejected.some(item => item.id === plugin.id);
          const update = installed && !matches && plugin.previousDigests?.includes(installed.digest)
            ? installed : undefined;
          const working = pending === plugin.id;
          const action = update ? (working ? 'Updating…' : 'Update') : (working ? 'Installing…' : 'Install');
          const ActionIcon = update ? RefreshCw : Download;
          return (
            <article className="hoh-marketplace-card" key={plugin.id} aria-labelledby={`marketplace-${plugin.id}`}>
              <div className="hoh-marketplace-card__main">
                <img className="hoh-marketplace-card__cover" src={covers[plugin.id]} alt="" />
                <div className="hoh-marketplace-card__body">
                  <div className="hoh-marketplace-card__title">
                    <h3 id={`marketplace-${plugin.id}`}>{plugin.name}</h3>
                    <span>v{plugin.version}</span>
                  </div>
                  <p>{plugin.description}</p>
                  <footer className="hoh-marketplace-card__actions">
                    {occupied && !update ? (
                      <span className="hoh-marketplace-card__status" role="status">
                        {matches ? <><Check aria-hidden="true" /> Installed</> :
                          installed ? `Different package installed (v${installed.version})` : 'Plugin ID in use'}
                      </span>
                    ) : (
                      <>
                        <button className="hoh-marketplace-card__install" type="button"
                          aria-label={`${action} ${plugin.name}`}
                          disabled={pending !== null || !supported || catalog === null}
                          onClick={() => void install(plugin.id, update?.digest)}>
                          <ActionIcon aria-hidden="true" /> {action}
                        </button>
                        {update ? <span className="hoh-marketplace-card__installed-version">
                          Installed v{update.version}
                        </span> : null}
                      </>
                    )}
                  </footer>
                  {failure?.id === plugin.id ? <p className="hoh-marketplace-card__error" role="alert">{failure.message}</p> : null}
                </div>
              </div>
              <details className="hoh-marketplace-card__readme">
                <summary aria-label={`README for ${plugin.name}`}>README <ChevronDown aria-hidden="true" /></summary>
                <div className="hoh-marketplace-card__markdown">
                  <ReactMarkdown skipHtml>{readmes[plugin.id]}</ReactMarkdown>
                  <a href={`${repository}/tree/${plugin.commit}/${plugin.id}`}
                    target="_blank" rel="noopener noreferrer">View source <ArrowUpRight aria-hidden="true" /></a>
                </div>
              </details>
            </article>
          );
        })}
      </div>
    </main>
  );
}
