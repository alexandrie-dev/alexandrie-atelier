import { createFileRoute, lazyRouteComponent } from "@tanstack/react-router";

export const Route = createFileRoute("/_chat/settings/appearance")({
  component: lazyRouteComponent(
    () => import("../components/settings/AppearanceSettingsPanel"),
    "AppearanceSettingsPanel",
  ),
});
