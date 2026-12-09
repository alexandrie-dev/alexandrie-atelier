import { useGT } from "gt-react";
import { useEffect, useRef, useState } from "react";
import type { ComponentProps } from "react";
import { FirstRunGate as T3FirstRunGate } from "../t3/base/web/components/onboarding/FirstRunGate";
import { Button } from "../t3/base/web/components/ui/button";
import type { EngineStatus } from "../hoh-host/engine";
import { LanConnectButton } from "./hoh-screens/LanAccessSettings";

declare global {
  interface Window {
    __HOH_SESSION_LIST_FAILURE__?: string;
  }
}

export function FirstRunGate(props: ComponentProps<typeof T3FirstRunGate>) {
  const [status, setStatus] = useState<EngineStatus | undefined>(() => window.__HOH_ENGINE_STATUS__);
  const [inventoryFailure, setInventoryFailure] = useState(() => window.__HOH_SESSION_LIST_FAILURE__);
  const [hasBeenReady, setHasBeenReady] = useState(() => window.__HOH_ENGINE_STATUS__?.state === "ready");
  const [restarting, setRestarting] = useState(false);
  const [restartError, setRestartError] = useState(false);
  const restartInFlight = useRef(false);
  const gt = useGT();

  useEffect(() => {
    const onStatus = () => {
      const next = window.__HOH_ENGINE_STATUS__;
      if (!next) return;
      setStatus(next);
      if (next.state === "ready") {
        setHasBeenReady(true);
        setRestartError(false);
      }
    };
    window.addEventListener("hoh-engine-status", onStatus);
    onStatus();
    return () => window.removeEventListener("hoh-engine-status", onStatus);
  }, []);

  useEffect(() => {
    const onInventoryStatus = () => setInventoryFailure(window.__HOH_SESSION_LIST_FAILURE__);
    window.addEventListener("hoh-session-list-status", onInventoryStatus);
    return () => window.removeEventListener("hoh-session-list-status", onInventoryStatus);
  }, []);

  if (status?.state === "failed") {
    const reason = status.reason === "start"
      ? gt("The engine process failed to launch.")
      : status.reason === "initialize"
        ? gt("The engine stopped before it could finish starting.")
        : status.reason === "stop"
          ? gt("Atelier could not stop the engine.")
          : gt("The engine could not complete its startup checks.");
    const restart = async () => {
      if (restartInFlight.current) return;
      const request = window.__HOH_RESTART_ENGINE__;
      if (!request) {
        setRestartError(true);
        return;
      }
      restartInFlight.current = true;
      setRestarting(true);
      setRestartError(false);
      try {
        await request();
      } catch {
        setRestartError(true);
      } finally {
        restartInFlight.current = false;
        setRestarting(false);
      }
    };

    return (
      <main className="flex h-dvh min-h-0 items-center justify-center bg-background px-6 text-foreground">
        <div className="flex max-w-sm flex-col items-center text-center">
          <h1 className="text-lg font-semibold">{gt("Atelier could not start its engine")}</h1>
          <p className="mt-2 text-sm text-muted-foreground">
            {reason}
          </p>
          {restartError ? <p role="alert" className="mt-3 text-sm text-destructive">{gt("Atelier could not reconnect to its engine. Close and reopen Atelier to recover safely.")}</p> : null}
          <Button className="mt-5" size="sm" variant="outline" disabled={restarting} onClick={() => void restart()}>
            {restarting ? gt("Restarting engine…") : gt("Restart engine")}
          </Button>
          <LanConnectButton className="mt-3" />
        </div>
      </main>
    );
  }

  if (inventoryFailure) {
    const retry = async () => {
      if (restartInFlight.current) return;
      const request = window.__HOH_RESTART_ENGINE__;
      if (!request) {
        setRestartError(true);
        return;
      }
      restartInFlight.current = true;
      setRestarting(true);
      setRestartError(false);
      try {
        await request();
      } catch {
        setRestartError(true);
      } finally {
        restartInFlight.current = false;
        setRestarting(false);
      }
    };

    return (
      <main className="flex h-dvh min-h-0 items-center justify-center bg-background px-6 text-foreground">
        <div className="flex max-w-sm flex-col items-center text-center">
          <h1 className="text-lg font-semibold">{gt("Atelier could not load your chats")}</h1>
          <p role="alert" className="mt-2 text-sm text-muted-foreground">{gt(inventoryFailure)}</p>
          {restartError ? <p role="alert" className="mt-3 text-sm text-destructive">{gt("Atelier could not reconnect to its engine. Close and reopen Atelier to recover safely.")}</p> : null}
          <Button className="mt-5" size="sm" variant="outline" disabled={restarting} onClick={() => void retry()}>
            {restarting ? gt("Restarting engine…") : gt("Reconnect engine")}
          </Button>
        </div>
      </main>
    );
  }

  const pendingContent = (
    <main className="flex h-dvh min-h-0 items-center justify-center bg-background px-6 text-foreground" role="status">
      <div className="flex max-w-sm flex-col items-center text-center">
        <h1 className="text-lg font-semibold">{gt("Starting Atelier")}</h1>
        <p className="mt-2 text-sm text-muted-foreground">{gt("Atelier is connecting to its engine and checking this workspace.")}</p>
        <LanConnectButton className="mt-3" />
      </div>
    </main>
  );
  if (!hasBeenReady && (status?.state === "starting" || status?.state === "restarting" || status?.state === "unavailable")) {
    return pendingContent;
  }
  return <T3FirstRunGate {...props} pendingContent={pendingContent} />;
}
