import { useRef, useSyncExternalStore } from 'react';
import { Check, ImagePlus } from 'lucide-react';
import { Button } from '~/components/ui/button';
import { chooseWallpaper, subscribeWallpaper, wallpapers, wallpaperSnapshot } from './wallpaper';

export function WallpaperSetting() {
  const { selected, photoUrl, pending, error } = useSyncExternalStore(subscribeWallpaper, wallpaperSnapshot);
  const input = useRef<HTMLInputElement>(null);
  return (
    <section className="atelier-wallpapers" aria-labelledby="atelier-background-title">
      <div className="atelier-wallpapers__head">
        <h3 id="atelier-background-title" className="text-base font-semibold">Background</h3>
        <input ref={input} type="file" accept="image/*" hidden aria-label="Choose a photo"
          onChange={event => {
            const file = event.currentTarget.files?.[0];
            event.currentTarget.value = '';
            if (file) void chooseWallpaper('photo', file);
          }}
        />
        {photoUrl && <>
          <Button size="xs" variant="outline" disabled={pending} onClick={() => input.current?.click()}>
            Replace photo
          </Button>
          <Button size="xs" variant="ghost" disabled={pending}
            onClick={() => void chooseWallpaper(selected === 'photo' ? 'theme' : selected, null)}>
            Remove photo
          </Button>
        </>}
      </div>
      <div className="atelier-wallpapers__choices" role="group" aria-labelledby="atelier-background-title">
        {wallpapers.map(({ id, label }) => {
          const upload = id === 'photo' && !photoUrl;
          return (
            <button type="button" key={id} disabled={pending} data-wallpaper={id}
              aria-pressed={upload ? undefined : selected === id}
              onClick={() => upload ? input.current?.click() : void chooseWallpaper(id)}>
              <span className="atelier-wallpapers__swatch">
                {upload && <ImagePlus size={19} aria-hidden="true" />}
                {selected === id && <span className="atelier-wallpapers__check"><Check size={13} strokeWidth={3} /></span>}
              </span>
              {upload ? 'Add photo' : label}
            </button>
          );
        })}
      </div>
      <p className="mt-2 text-xs text-muted-foreground">Shown on Home and in chats. Your photo stays on this device.</p>
      {error && <p role="alert" className="mt-2 text-xs text-destructive">{error}</p>}
    </section>
  );
}
