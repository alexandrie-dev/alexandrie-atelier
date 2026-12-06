import { converter } from "culori/fn";
import { describe, expect, it } from "vite-plus/test";

import "~/index.css";
import { getThemeSnapshot, refreshTheme, setAppearanceMode, setTheme } from "~/hooks/useTheme";
import {
  createVividThemeColors,
  getStandardPaintedThemeColors,
  getThemeColorVariable,
  installCustomTheme,
  parseThemeFile,
  removeCustomTheme,
  THEME_APPEARANCE_MODE_STORAGE_KEY,
  THEME_FILE_VERSION,
  THEME_FOLLOW_SYSTEM_STORAGE_KEY,
  THEME_HALVES_STORAGE_KEY,
  themeColorToHex,
} from "~/themePalette";

const toRgb = converter("rgb");

function paintedChannels(variable: string, canvas: readonly number[] = [0, 0, 0]): number[] {
  const probe = document.createElement("div");
  probe.style.backgroundColor = `var(${variable})`;
  document.body.append(probe);
  try {
    const color = toRgb(getComputedStyle(probe).backgroundColor)!;
    const alpha = color.alpha ?? 1;
    return [color.r, color.g, color.b].map(
      (channel, index) => (channel * alpha + (canvas[index]! / 255) * (1 - alpha)) * 255,
    );
  } finally {
    probe.remove();
  }
}

describe("standard painted theme colors", () => {
  it("match the chip surfaces index.css paints", () => {
    const root = document.documentElement;
    try {
      for (const appearance of ["light", "dark"] as const) {
        root.classList.toggle("dark", appearance === "dark");
        const colors = getStandardPaintedThemeColors(appearance);
        const canvas = paintedChannels("--background");
        for (const [variable, role] of [
          ["--background", "canvas"],
          ["--card", "surface"],
          ["--surface-raised", "surfaceRaised"],
          ["--message-surface", "messageSurface"],
        ] as const) {
          const expected = toRgb(colors[role])!;
          const painted = paintedChannels(variable, canvas);
          [expected.r, expected.g, expected.b].forEach((channel, index) => {
            expect(Math.abs(channel * 255 - painted[index]!), `${appearance} ${role}`).toBeLessThan(
              1.5,
            );
          });
        }
      }
    } finally {
      root.classList.remove("dark");
    }
  });
});

describe("stored custom theme painting", () => {
  it("fills partial palettes from their own seeds and preserves explicit surfaces in both appearances", () => {
    const theme = parseThemeFile({
      version: THEME_FILE_VERSION,
      name: "Seeded surfaces",
      appearance: "dark",
      colors: { canvas: "#122641", accent: "#56bdde", surfaceOverlay: "#19394a" },
      variants: {
        light: { canvas: "#f6eddc", accent: "#a73835", surfaceOverlay: "#fff8e9" },
      },
    });
    for (const [appearance, colors, overlay] of [
      ["dark", theme.colors, "#19394a"],
      ["light", theme.variants!.light!, "#fff8e9"],
    ] as const) {
      const expected = createVividThemeColors(appearance, colors.canvas, colors.accent);
      expect(colors.surface).toBe(expected.surface);
      expect(colors.surfaceRaised).toBe(expected.surfaceRaised);
      expect(colors.messageAction).toBe(expected.messageAction);
      expect(themeColorToHex(colors.surfaceOverlay)).toBe(overlay);
    }
  });

  it.each(["light", "dark"] as const)(
    "clears a removed %s theme from the DOM and repaints when its palette becomes available",
    (appearance) => {
      const root = document.documentElement;
      const id = `atelier-theme-paint-fixture-${appearance}`;
      const preferences = [
        "t3code:theme",
        THEME_APPEARANCE_MODE_STORAGE_KEY,
        THEME_FOLLOW_SYSTEM_STORAGE_KEY,
        THEME_HALVES_STORAGE_KEY,
      ].map((key) => [key, localStorage.getItem(key)] as const);
      const probe = document.body.appendChild(document.createElement("div"));
      probe.dataset.atelierThemeFixture = "";
      const opacity = () => getComputedStyle(probe).opacity;
      const background = () => themeColorToHex(
        getComputedStyle(root).getPropertyValue(getThemeColorVariable("canvas")).trim(),
      );
      const install = (canvas: string) => installCustomTheme(parseThemeFile({
        version: THEME_FILE_VERSION,
        id,
        name: `Atelier theme paint fixture ${appearance}`,
        appearance,
        colors: { canvas, accent: "#5176ac" },
        css: "[data-atelier-theme-fixture] { opacity: 0.37 }",
      }));
      try {
        expect(install("#294254").id).toBe(id);
        expect(setAppearanceMode(appearance)).toBe(true);
        expect(setTheme(id)).toBe(true);
        expect(root.dataset.themeId).toBe(id);
        expect(background()).toBe("#294254");
        expect(opacity()).toBe("0.37");

        removeCustomTheme(id);
        refreshTheme();
        expect(getThemeSnapshot().theme).toBe("system");
        expect(root.dataset.themeId).not.toBe(id);
        expect(background()).not.toBe("#294254");
        expect(opacity()).toBe("1");

        expect(install("#314968").id).toBe(id);
        refreshTheme();
        expect(getThemeSnapshot().theme).toBe(id);
        expect(root.dataset.themeId).toBe(id);
        expect(background()).toBe("#314968");
        expect(opacity()).toBe("0.37");
      } finally {
        removeCustomTheme(id);
        for (const [key, value] of preferences) {
          if (value === null) localStorage.removeItem(key);
          else localStorage.setItem(key, value);
        }
        probe.remove();
        refreshTheme();
      }
    },
  );
});
