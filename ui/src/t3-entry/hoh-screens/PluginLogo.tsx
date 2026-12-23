import { ImagePlus, RotateCcw } from 'lucide-react';
import { useRef, useState, type ReactNode } from 'react';
import { changeLogo, isLogo, useLogoOverride, type LogoKey } from './plugin-logo-store';

// Never load a package URL or insert SVG markup into the host document.
export function PluginLogo({ logoKey, logo, children }: {
  logoKey: LogoKey; logo?: string; children: ReactNode;
}) {
  const custom = useLogoOverride(logoKey);
  const [failedCustom, setFailedCustom] = useState<string>();
  const [failedLogo, setFailedLogo] = useState<string>();
  const override = isLogo(custom) && custom !== failedCustom;
  const src = override ? custom : logo;
  if (!isLogo(src) || (!override && src === failedLogo)) return children;
  return <img key={src} className="hoh-plugin-image" src={src} alt="" draggable={false}
    onError={() => override ? setFailedCustom(src) : setFailedLogo(src)} />;
}

export function PluginLogoSettings({ logoKey, name }: { logoKey: LogoKey; name: string }) {
  const custom = useLogoOverride(logoKey);
  const input = useRef<HTMLInputElement>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  async function save(file: File | null) {
    setPending(true);
    setError('');
    try {
      await changeLogo(logoKey, file);
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setPending(false);
    }
  }
  return (
    <>
      <input hidden ref={input} type="file" accept="image/png,image/jpeg,image/webp,image/gif,image/avif,image/svg+xml"
        onChange={event => {
          const file = event.currentTarget.files?.[0];
          event.currentTarget.value = '';
          if (file) void save(file);
        }} />
      <button className="hoh-plugin-source" type="button" disabled={pending}
        aria-label={`Change logo for ${name}`} onClick={() => input.current?.click()}>
        <ImagePlus aria-hidden /> Change logo
      </button>
      {custom && <button className="hoh-plugin-source" type="button" disabled={pending}
        aria-label={`Reset logo for ${name}`} onClick={() => void save(null)}>
        <RotateCcw aria-hidden /> Reset logo
      </button>}
      {error && <span role="alert">{error}</span>}
    </>
  );
}
