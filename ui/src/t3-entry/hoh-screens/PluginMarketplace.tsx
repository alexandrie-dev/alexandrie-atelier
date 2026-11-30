import { ArrowUpRight, Check, ChevronDown, Download } from 'lucide-react';
import { useState } from 'react';
import ReactMarkdown from 'react-markdown';
import { usePrimaryEnvironment } from '~/state/environments';
import { externalUiError, installMarketplacePlugin, useExternalUiCatalog } from './external-ui-sdk';
import listings from './marketplace/official.json';
import cabinetCover from './marketplace/cabinet.webp';
import carouselCover from './marketplace/carousel.webp';
import cabinetReadme from './marketplace/cabinet.md?raw';
import carouselReadme from './marketplace/carousel.md?raw';
import './plugin-marketplace.css';

const repository = 'https://github.com/alexandrie-dev/ah-plugins';
const covers: Record<string, string> = { cabinet: cabinetCover, carousel: carouselCover };
const readmes: Record<string, string> = { cabinet: cabinetReadme, carousel: carouselReadme };

export function PluginMarketplace() {
  const { desktop, catalog } = useExternalUiCatalog();
  const platform = usePrimaryEnvironment()?.serverConfig?.environment.platform.os;
  const [pending, setPending] = useState<string | null>(null);
  const [failure, setFailure] = useState<{ id: string; message: string } | null>(null);
  if (!desktop) return null;
  const supported = platform === 'linux' || (platform === undefined && catalog !== null);

  const install = async (id: string) => {
    setPending(id);
    setFailure(null);
    try {
      await installMarketplacePlugin(id);
    } catch (error) {
      setFailure({ id, message: externalUiError(error, 'The plugin could not be installed. Try again.') });
    } finally {
      setPending(null);
    }
  };

  return (
    <section className="hoh-marketplace" aria-labelledby="hoh-marketplace-heading">
      <header className="hoh-marketplace__header">
        <h2 id="hoh-marketplace-heading">Marketplace</h2>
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
          return (
            <article className="hoh-marketplace-card" key={plugin.id} aria-labelledby={`marketplace-${plugin.id}`}>
              <img className="hoh-marketplace-card__cover" src={covers[plugin.id]} alt="" />
              <div className="hoh-marketplace-card__body">
                <div className="hoh-marketplace-card__title">
                  <h3 id={`marketplace-${plugin.id}`}>{plugin.name}</h3>
                  <span>v{plugin.version}</span>
                </div>
                <p>{plugin.description}</p>
                <footer className="hoh-marketplace-card__actions">
                  {occupied ? (
                    <span className="hoh-marketplace-card__status" role="status">
                      {matches ? <><Check aria-hidden="true" /> Installed</> :
                        installed ? `Different package installed (v${installed.version})` : 'Plugin ID in use'}
                    </span>
                  ) : (
                    <button className="hoh-marketplace-card__install" type="button"
                      aria-label={pending === plugin.id ? `Installing ${plugin.name}` : `Install ${plugin.name}`}
                      disabled={pending !== null || !supported} onClick={() => void install(plugin.id)}>
                      <Download aria-hidden="true" /> {pending === plugin.id ? 'Installing…' : 'Install'}
                    </button>
                  )}
                </footer>
                {failure?.id === plugin.id ? <p className="hoh-marketplace-card__error" role="alert">{failure.message}</p> : null}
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
    </section>
  );
}
