from urllib.parse import parse_qs

import httpx

from o11y_logs.identity import (
    GOOGLE_IDENTITY_URL,
    JWT_BEARER_GRANT,
    InstallationCredentials,
    InstallationIdentity,
)

IDENTITY = InstallationIdentity("client_app", "inst_1", "https://auth.example")


class FakeEndpoints:
    """The metadata server and the Spiral token endpoint; installation tokens last 3600 s."""

    def __init__(self) -> None:
        self.token_requests: list[dict[str, str]] = []
        self.issued = 0

    def __call__(self, request: httpx.Request) -> httpx.Response:
        if str(request.url).startswith(GOOGLE_IDENTITY_URL):
            assert request.headers["Metadata-Flavor"] == "Google"
            assert request.url.params["audience"] == "https://auth.example/oauth/token"
            return httpx.Response(200, text="google-id-token")
        assert str(request.url) == "https://auth.example/oauth/token"
        form = {key: values[0] for key, values in parse_qs(request.content.decode()).items()}
        self.token_requests.append(form)
        self.issued += 1
        return httpx.Response(
            200,
            json={
                "access_token": f"{form['client_id']}-token-{self.issued}",
                "token_type": "Bearer",
                "expires_in": 3600,
            },
        )


def credentials(endpoints: FakeEndpoints, now: list[float]) -> InstallationCredentials:
    return InstallationCredentials(
        IDENTITY,
        scandal_url=None,
        http=httpx.Client(transport=httpx.MockTransport(endpoints)),
        client_factory=lambda token: token,  # type: ignore[arg-type,return-value]
        clock=lambda: now[0],
    )


def test_exchanges_google_identity_for_app_then_installation_token() -> None:
    endpoints = FakeEndpoints()

    client = credentials(endpoints, [0.0]).client()

    assert endpoints.token_requests == [
        {"grant_type": JWT_BEARER_GRANT, "client_id": "client_app", "assertion": "google-id-token"},
        {"grant_type": JWT_BEARER_GRANT, "client_id": "inst_1", "assertion": "client_app-token-1"},
    ]
    assert client == "inst_1-token-2"


def test_rebuilds_the_client_only_near_expiry() -> None:
    endpoints, now = FakeEndpoints(), [0.0]
    source = credentials(endpoints, now)

    first = source.client()
    now[0] = 3299.0
    assert source.client() is first
    now[0] = 3300.0
    assert source.client() == "inst_1-token-4"
    assert len(endpoints.token_requests) == 4
