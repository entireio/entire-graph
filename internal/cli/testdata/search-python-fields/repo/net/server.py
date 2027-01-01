"""Runs a web server until it is shut down."""

from net.packet import Channel, Packetizer


class BaseRunner:
    shutdown_timeout: float = 60.0

    def __init__(self, server):
        self.server = server
        self.sites = []
        self.shutdown_callbacks = []

    def cleanup(self):
        """Graceful shutdown: stop the sites, then the web server."""
        for site in self.sites:
            site.stop()
        self.server.shutdown(self.shutdown_timeout)


class ServerRunner(BaseRunner):
    def __init__(self, web_server, graceful_shutdown=True):
        super().__init__(web_server)
        self.web_server = web_server
        self.graceful_shutdown = graceful_shutdown
        self.server_shutdown_timeout = 5


class Session:
    session_cookie = "session"
    signer_key = ""

    def __init__(self, signer_key, session_cookie="session"):
        self.signer_key = signer_key
        self.session_cookie = session_cookie
        self.cookie_signing = True

    def __call__(self, headers):
        """Sign the session and set it as a cookie."""
        headers["cookie"] = self.session_cookie + "=" + self.sign(headers)

    def sign(self, headers):
        return self.signer_key + str(headers)


def connect(socket):
    return Channel(Packetizer(socket))
