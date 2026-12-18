import type { SpiralAppValue } from "@spiraldb/appkit";
import type { SpiralAuthSource } from "@spiraldb/react/spiral";
import type { AuthState, UserInfo } from "@spiraldb/sdk";

type SignedIn = Extract<SpiralAppValue["session"], { status: "signed-in" }>;

/**
 * The Spiral components' view of the session the app's server holds, for one signed-in person in
 * one Organization: the page makes a new one when either changes. The page has no token: the
 * server attaches one to every request it relays, so `getAccessToken` has nothing to give, and
 * signing in or out is `SpiralApp`'s form post to the server.
 */
export class SessionAuth implements SpiralAuthSource {
  private readonly state: AuthState;

  constructor(
    private readonly session: SignedIn,
    private readonly actions: Pick<SpiralAppValue, "signIn" | "signOut">,
  ) {
    this.state = {
      status: "signed-in",
      userId: session.user.id,
      organizationId: session.organization.id,
      // The server keeps the tokens fresh; the page's view of the session does not expire.
      expiresAt: Number.MAX_SAFE_INTEGER,
    };
  }

  getState = () => this.state;
  // The state never changes: a different person or Organization is a different instance.
  subscribe = () => () => undefined;
  getAccessToken = async () => undefined;
  dispose() {}
  async signIn() {
    this.actions.signIn();
  }
  async switchOrganization() {
    this.actions.signIn({ prompt: "select_account" });
  }
  async signOut() {
    this.actions.signOut();
  }
  isRedirect() {
    // The server finishes sign-in at its own callback; no page is a redirect URI.
    return false;
  }
  async handleRedirect(): Promise<{ returnTo: string }> {
    throw new Error("The app's server finishes sign-in.");
  }
  async user(): Promise<UserInfo> {
    const { id, name, email, picture } = this.session.user;
    return { sub: id, name, email, picture } as UserInfo;
  }
}
