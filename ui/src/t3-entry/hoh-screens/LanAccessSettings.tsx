import { invoke, isTauri } from '@tauri-apps/api/core';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { SettingsSection } from '~/components/settings/settingsLayout';
import { Button } from '~/components/ui/button';
import { Dialog, DialogHeader, DialogPopup, DialogTitle, DialogTrigger } from '~/components/ui/dialog';
import { Input } from '~/components/ui/input';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '~/components/ui/select';
import { browserSession } from '../../hoh-host/browserSession';
import './lan-access.css';

type Adapter = { name: string; address: string; prefix: number };
type Device = { id: string; name: string; pairedAt: number; expiresAt: number };
type BrowserAccess = { address: string; fingerprint: string; invitationOpen: boolean; link: string | null };
type Settings = {
  interfaces: Adapter[];
  sharing: Adapter | null;
  invitationOpen: boolean;
  invitation: string | null;
  browser: BrowserAccess | null;
  devices: Device[];
  savedHost: string | null;
  clientOpen: boolean;
};
type Action = { type: 'status' | 'stop' | 'invite' | 'cancelInvite' | 'inviteBrowser' | 'cancelBrowserInvite' | 'connect' | 'forget' }
  | { type: 'start'; interface: string; address: string }
  | { type: 'pair'; address: string; token: string; name: string }
  | { type: 'revoke'; id: string };

const adapterKey = ({ name, address }: Adapter) => name + '/' + address;
const errorText = (error: unknown) =>
  typeof error === 'string' ? error : 'Atelier could not complete the LAN action.';

export function lanAddress() {
  return document.documentElement.dataset.atelierLan;
}

export function LanClientConnection() {
  const [error, setError] = useState('');
  const address = lanAddress();
  if (!address) return null;
  const browser = document.documentElement.hasAttribute('data-atelier-browser');
  const disconnect = async () => {
    if (!browser) return invoke('lan_client_disconnect');
    const response = await browserSession('logout');
    if (!response.ok) throw new Error();
    location.replace('/');
  };
  return (
    <div className="atelier-lan-row atelier-lan-status">
      <span className="truncate" title={'Atelier host ' + address}>{address}</span>
      <Button size="xs" variant="ghost" onClick={() => {
        void disconnect().catch(reason => setError(errorText(reason)));
      }}>{browser ? 'Sign out' : 'Disconnect'}</Button>
      {error && <span role="alert">{error}</span>}
    </div>
  );
}

export function LanAccessSettings() {
  if (lanAddress()) return <SettingsSection id="lan-access" title="LAN connection"><LanClientConnection /></SettingsSection>;
  if (!localLanAvailable()) return null;
  return <LocalLanSettings />;
}

function localLanAvailable() {
  return isTauri() && /^(?:Linux|Mac)/.test(navigator.platform) && !lanAddress();
}

export function LanConnectButton({ className }: { className?: string }) {
  if (!localLanAvailable()) return null;
  return (
    <Dialog>
      <DialogTrigger render={<Button type="button" size="sm" variant="outline" className={className} />}>
        Connect to another Atelier
      </DialogTrigger>
      <DialogPopup>
        <DialogHeader><DialogTitle>Connect to another Atelier</DialogTitle></DialogHeader>
        <LocalLanSettings connectOnly />
      </DialogPopup>
    </Dialog>
  );
}

function LocalLanSettings({ connectOnly = false }: { connectOnly?: boolean }) {
  const [settings, setSettings] = useState<Settings>();
  const [adapterKeySelected, setAdapter] = useState('');
  const [invitation, setInvitation] = useState('');
  const [browserLink, setBrowserLink] = useState('');
  const [address, setAddress] = useState('');
  const [token, setToken] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState('');
  const [feedback, setFeedback] = useState('');
  const [operation, setOperation] = useState<Action['type']>();
  const revision = useRef(0);
  const busy = useRef(false);
  const invitationField = useRef<HTMLTextAreaElement>(null);
  const browserField = useRef<HTMLTextAreaElement>(null);

  const apply = (status: Settings) => {
    setSettings(status);
    setInvitation(previous => status.invitation ?? (status.invitationOpen ? previous : ''));
    setBrowserLink(previous => status.browser?.link ?? (status.browser?.invitationOpen ? previous : ''));
    setAdapter(previous => status.interfaces.some(adapter => adapterKey(adapter) === previous)
      ? previous : status.interfaces[0] ? adapterKey(status.interfaces[0]) : '');
  };

  useEffect(() => {
    let active = true;
    const refresh = () => {
      if (busy.current) return;
      const current = ++revision.current;
      void invoke<Settings>('lan_settings', { action: { type: 'status' } }).then(status => {
        if (active && current === revision.current) apply(status);
      }, reason => {
        if (active && current === revision.current) setError(errorText(reason));
      });
    };
    refresh();
    const timer = setInterval(refresh, 3000);
    return () => { active = false; clearInterval(timer); };
  }, []);

  const act = async (action: Action) => {
    if (busy.current) return;
    busy.current = true;
    revision.current++;
    setOperation(action.type);
    setError('');
    setFeedback('');
    try {
      apply(await invoke<Settings>('lan_settings', { action }));
      if (action.type === 'pair') { setToken(''); setName(''); }
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      busy.current = false;
      setOperation(undefined);
    }
  };

  const adapter = settings?.interfaces.find(item => adapterKey(item) === adapterKeySelected);
  const sharing = settings?.sharing;
  const pairedBrowser = settings?.devices.some(device => device.id.startsWith('browser-') && device.expiresAt * 1000 > Date.now());
  const disabled = operation !== undefined;
  const pair = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void act({ type: 'pair', address: address.trim(), token: token.trim(), name: name.trim() });
  };
  const copy = async (browser = false) => {
    const label = browser ? 'Link' : 'Token';
    try {
      await navigator.clipboard.writeText(browser ? browserLink : invitation);
      setFeedback(label + ' copied.');
    } catch {
      (browser ? browserField : invitationField).current?.select();
      setFeedback(label + ' selected. Use your keyboard to copy it.');
    }
  };

  const content = (
    <div className="atelier-lan-settings">
      {!connectOnly && (
        <div className="atelier-lan-group">
          <h3>Share this computer</h3>
          <p className="atelier-lan-note">
            Paired devices can read your chats and send messages using the permissions set on this computer.
            An agent in Full access can act with your computer account’s permissions.
          </p>
          {sharing ? (
            <div className="atelier-lan-row">
              <span className="font-mono">{sharing.address}</span>
              <Button size="sm" disabled={disabled} onClick={() => void act({ type: 'inviteBrowser' })}>
                {settings?.browser?.invitationOpen ? 'Replace browser link' : 'Create browser link'}
              </Button>
              <Button size="sm" variant="outline" disabled={disabled} onClick={() => void act({ type: 'invite' })}>
                {settings?.invitationOpen ? 'Replace invitation' : 'Create invitation'}
              </Button>
              <Button size="sm" variant="outline" disabled={disabled} onClick={() => void act({ type: 'stop' })}>Stop sharing</Button>
            </div>
          ) : settings?.interfaces.length ? (
            <div className="atelier-lan-row">
              <Select value={adapterKeySelected} onValueChange={value => { if (typeof value === 'string') setAdapter(value); }} disabled={disabled}
                items={settings.interfaces.map(item => ({ value: adapterKey(item), label: item.name + ' · ' + item.address }))}>
                <SelectTrigger aria-label="LAN network" className="w-auto"><SelectValue /></SelectTrigger>
                <SelectPopup>{settings.interfaces.map(item => (
                  <SelectItem key={adapterKey(item)} value={adapterKey(item)}>{item.name} · {item.address}</SelectItem>
                ))}</SelectPopup>
              </Select>
              <Button size="sm" disabled={disabled || !adapter} onClick={() => {
                if (adapter) void act({ type: 'start', interface: adapter.name, address: adapter.address });
              }}>Enable LAN sharing</Button>
            </div>
          ) : settings ? <p className="atelier-lan-note">Connect to a local Wi-Fi or Ethernet network with a private IPv4 address to share.</p> : null}
          {sharing && pairedBrowser && !settings?.browser && (
            <p role="alert" className="text-destructive">Browser access is unavailable. Try creating a new browser link.</p>
          )}
          {settings?.browser && (settings.browser.invitationOpen || pairedBrowser) && (
            <div className="atelier-lan-invitation">
              {settings.browser.invitationOpen ? (
                <>
                  {browserLink ? (
                    <>
                      <label htmlFor="atelier-lan-browser">One-time browser link</label>
                      <p className="atelier-lan-note">Open this link on a trusted computer on the same network within five minutes.</p>
                      <textarea id="atelier-lan-browser" ref={browserField} rows={2} readOnly spellCheck={false} value={browserLink} />
                    </>
                  ) : <p>A browser link is still active. Replace it to copy a new one.</p>}
                  <div className="atelier-lan-row">
                    {browserLink && <Button size="sm" onClick={() => void copy(true)}>Copy link</Button>}
                    <Button size="sm" variant="ghost" disabled={disabled} onClick={() => void act({ type: 'cancelBrowserInvite' })}>Cancel link</Button>
                  </div>
                </>
              ) : (
                <p>Reopen Atelier in a paired browser at <code>{settings.browser.address}</code></p>
              )}
              <p className="atelier-lan-note">
                If the browser warns about the local certificate, continue only if its SHA-256 fingerprint matches.
                <code className="atelier-lan-fingerprint">{settings.browser.fingerprint}</code>
              </p>
            </div>
          )}
          {invitation && (
            <div className="atelier-lan-invitation">
              <label htmlFor="atelier-lan-invitation">One-time pairing token</label>
              <p className="atelier-lan-note">Enter the IP and token on the other device within five minutes.</p>
              <textarea id="atelier-lan-invitation" ref={invitationField} rows={2} readOnly value={invitation} />
              <div className="atelier-lan-row">
                <Button size="sm" variant="outline" onClick={() => void copy()}>Copy token</Button>
                <Button size="sm" variant="ghost" disabled={disabled} onClick={() => void act({ type: 'cancelInvite' })}>Cancel invitation</Button>
              </div>
            </div>
          )}
          {feedback && (browserLink || invitation) && <p role="status" className="atelier-lan-note">{feedback}</p>}
          {Boolean(settings?.devices.length) && (
            <div>
              <h4>Paired devices</h4>
              <ul>
                {settings?.devices.map(device => (
                  <li key={device.id} className="atelier-lan-device">
                    <span className="min-w-0 truncate" title={device.id}>{device.name}
                      <span className="ml-2 text-xs text-muted-foreground">
                        {device.expiresAt * 1000 <= Date.now() ? 'Expired' : 'Paired ' + new Date(device.pairedAt * 1000).toLocaleDateString()}
                      </span>
                    </span>
                    <Button size="xs" variant="outline" disabled={disabled} onClick={() => void act({ type: 'revoke', id: device.id })}>Revoke</Button>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
        <div className="atelier-lan-group">
          {!connectOnly && <h3>Connect to another Atelier</h3>}
          {settings?.savedHost && (
            <div className="atelier-lan-row">
              <span className="font-mono">{settings.savedHost}</span>
              <Button size="sm" variant="outline" disabled={disabled} onClick={() => void act({ type: 'connect' })}>
                {settings.clientOpen ? 'Show connected window' : 'Connect'}
              </Button>
              <Button size="sm" variant="ghost" disabled={disabled} onClick={() => void act({ type: 'forget' })}>Forget</Button>
            </div>
          )}
          <form onSubmit={pair} className="atelier-lan-form" autoComplete="off">
            <label>Host IP address
              <Input value={address} onChange={event => setAddress(event.target.value)} placeholder="192.168.1.10" maxLength={15} required />
            </label>
            <label>Pairing token
              <Input value={token} onChange={event => setToken(event.target.value)} type="password" maxLength={8192} required />
            </label>
            <label>This device’s name
              <Input value={name} onChange={event => setName(event.target.value)} maxLength={80} required />
            </label>
            <Button className="justify-self-start" size="sm" type="submit" disabled={disabled || settings?.clientOpen}>
              {operation === 'pair' ? 'Connecting…' : 'Pair and connect'}
            </Button>
          </form>
        </div>
        {error && <p role="alert" className="text-destructive">{error}</p>}
    </div>
  );
  return connectOnly ? content : <SettingsSection id="lan-access" title="LAN access">{content}</SettingsSection>;
}
