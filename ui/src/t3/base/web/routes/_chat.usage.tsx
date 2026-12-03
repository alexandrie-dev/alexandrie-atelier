import { createFileRoute, lazyRouteComponent } from "@tanstack/react-router";

export const Route = createFileRoute("/_chat/usage")({
  component: lazyRouteComponent(() => import("../components/usage/UsagePage"), "UsagePage"),
});
