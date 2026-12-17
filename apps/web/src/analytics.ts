import { workspaceRoute } from "./routes.ts";

const domain = "o11y.spiral.build";
const origin = `https://${domain}`;
let lastPath: string | undefined;

/** Count path changes, including router replacements, without tracking filter changes. */
export async function trackPageview(pathname: string) {
  if (!import.meta.env.PROD || location.origin !== origin) return;

  try {
    const { init, track } = await import("@plausible-analytics/tracker");
    if (lastPath === pathname) return;
    if (lastPath === undefined) {
      init({
        domain,
        autoCapturePageviews: false,
        logging: false,
        // Discard the SDK's default referrer, URL and any event properties.
        transformRequest({ n, d, u, v }) {
          if (n !== "pageview") return null;
          const page = pagePath(new URL(u).pathname);
          return page ? { n, d, v, u: origin + page } : null;
        },
      });
    }
    lastPath = pathname;
    track("pageview", { url: origin + pathname });
  } catch {
    // Blocking analytics must not interrupt navigation.
  }
}

function pagePath(pathname: string) {
  if (pathname === "/docs" || pathname === "/docs/") return "/docs";
  const route = workspaceRoute(pathname);
  switch (route.kind) {
    case "home":
      return "/";
    case "setup":
      return "/setup";
    case "sink":
      return route.section
        ? `/explore/manage/${route.section}`
        : `/explore/${route.view.toLowerCase()}`;
    case "ingestReturn":
    case "unknown":
      return null;
  }
}
