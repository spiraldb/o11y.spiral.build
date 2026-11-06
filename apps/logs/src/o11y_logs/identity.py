"""The Spiral identity of the deployed services: an Application installation, or the SDK default.

On GCP the services run as the o11y Application's installation. The ``o11y-logs`` service
account's Google ID token is exchanged for an app token and that for an installation token,
both through RFC 7523 JWT-bearer grants at the Spiral token endpoint, the same exchange as the
Rust SDK's ``Installation.authenticate()``. The Python ``spiral.Client`` takes a fixed token
only, so ``InstallationCredentials`` rebuilds the client before the token expires. Without an
installation configured, ``spiral.Client()`` reads ``SPIRAL_TOKEN`` or a saved ``spiral login``.
"""

import logging
import threading
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass

import httpx
import spiral

_LOGGER = logging.getLogger(__name__)

DEFAULT_AUTH_URL = "https://auth.spiraldb.com"
GOOGLE_IDENTITY_URL = (
    "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/identity"
)
JWT_BEARER_GRANT = "urn:ietf:params:oauth:grant-type:jwt-bearer"
REFRESH_MARGIN_SECONDS = 300.0
# Used when a token response omits ``expires_in``, which RFC 6749 only recommends.
_FALLBACK_EXPIRES_IN_SECONDS = 900.0
_HTTP_TIMEOUT_SECONDS = 30.0

type ClientSource = Callable[[], spiral.Client]
"""Returns a ``spiral.Client`` whose credentials are valid now; call it per unit of work."""


class TokenExchangeError(RuntimeError):
    """The metadata server or the Spiral token endpoint refused a step of the exchange."""


@dataclass(frozen=True)
class InstallationIdentity:
    """``O11Y_APP_CLIENT_ID`` (``client_...``), ``O11Y_INSTALLATION_ID`` (``inst_...``) and
    ``SPIRAL_AUTH_URL``."""

    app_client_id: str
    installation_id: str
    auth_url: str = DEFAULT_AUTH_URL

    @property
    def token_endpoint(self) -> str:
        return f"{self.auth_url.rstrip('/')}/oauth/token"

    @classmethod
    def from_env(cls, env: Mapping[str, str]) -> "InstallationIdentity | None":
        """The installation identity, or ``None`` when neither ID is set."""
        app_client_id = env.get("O11Y_APP_CLIENT_ID") or ""
        installation_id = env.get("O11Y_INSTALLATION_ID") or ""
        if not app_client_id and not installation_id:
            return None
        if not (app_client_id and installation_id):
            raise ValueError("set both O11Y_APP_CLIENT_ID and O11Y_INSTALLATION_ID, or neither")
        return cls(app_client_id, installation_id, env.get("SPIRAL_AUTH_URL") or DEFAULT_AUTH_URL)


@dataclass(frozen=True)
class AccessToken:
    value: str
    expires_at: float
    """On the credentials' clock (``time.monotonic`` by default)."""


class InstallationCredentials:
    """A ``spiral.Client`` acting as the installation, rebuilt when its token nears expiry.

    ``client()`` is thread-safe; callers that arrive during a renewal wait for the new client.
    """

    def __init__(
        self,
        identity: InstallationIdentity,
        *,
        scandal_url: str | None,
        http: httpx.Client | None = None,
        client_factory: Callable[[str], spiral.Client] | None = None,
        clock: Callable[[], float] = time.monotonic,
        refresh_margin_s: float = REFRESH_MARGIN_SECONDS,
    ) -> None:
        self._identity = identity
        self._http = http or httpx.Client(timeout=_HTTP_TIMEOUT_SECONDS)
        self._client_factory = client_factory or (
            lambda token: spiral.Client(token=token, scandal_url=scandal_url)
        )
        self._clock = clock
        self._refresh_margin_s = refresh_margin_s
        self._client: spiral.Client | None = None
        self._expires_at = 0.0
        self._lock = threading.Lock()

    def client(self) -> spiral.Client:
        with self._lock:
            if self._client is None or self._clock() >= self._expires_at - self._refresh_margin_s:
                token = self.exchange()
                self._client = self._client_factory(token.value)
                self._expires_at = token.expires_at
                _LOGGER.info(
                    "renewed installation token for %s; valid for %.0f s",
                    self._identity.installation_id,
                    token.expires_at - self._clock(),
                )
            return self._client

    def exchange(self) -> AccessToken:
        """Google ID token -> app token -> installation token."""
        google_id_token = self._google_id_token()
        app_token = self._jwt_bearer(self._identity.app_client_id, google_id_token)
        return self._jwt_bearer(self._identity.installation_id, app_token.value)

    def _google_id_token(self) -> str:
        response = self._http.get(
            GOOGLE_IDENTITY_URL,
            params={"audience": self._identity.token_endpoint, "format": "full"},
            headers={"Metadata-Flavor": "Google"},
        )
        _raise_for_status(response, "Google ID token from the metadata server")
        return response.text.strip()

    def _jwt_bearer(self, client_id: str, assertion: str) -> AccessToken:
        issued_at = self._clock()
        response = self._http.post(
            self._identity.token_endpoint,
            data={"grant_type": JWT_BEARER_GRANT, "client_id": client_id, "assertion": assertion},
        )
        _raise_for_status(response, f"JWT-bearer token for {client_id}")
        body = response.json()
        expires_in = float(body.get("expires_in") or _FALLBACK_EXPIRES_IN_SECONDS)
        return AccessToken(value=body["access_token"], expires_at=issued_at + expires_in)


def spiral_client_source(
    identity: InstallationIdentity | None, *, scandal_url: str | None
) -> ClientSource:
    """The one way the services obtain a ``spiral.Client``; logs which identity is in use."""
    if identity is None:
        _LOGGER.info("Spiral identity: SDK default credentials (SPIRAL_TOKEN or `spiral login`)")
        client = spiral.Client(scandal_url=scandal_url)
        return lambda: client
    _LOGGER.info(
        "Spiral identity: installation %s of application %s through %s",
        identity.installation_id,
        identity.app_client_id,
        identity.token_endpoint,
    )
    return InstallationCredentials(identity, scandal_url=scandal_url).client


def _raise_for_status(response: httpx.Response, what: str) -> None:
    if response.is_success:
        return
    raise TokenExchangeError(f"{what}: HTTP {response.status_code}: {response.text[:500]}")
