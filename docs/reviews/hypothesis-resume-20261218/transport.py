"""One verified HTTPS channel through the configured loopback HTTP proxy.
Only establish TLS and GET the model list before generation. Never retry a POST.
"""
from contextlib import contextmanager
import http.client
import json
import ssl
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import getproxies

import httpx

HOST="api.openai.com"
BASE="https://"+HOST+"/v1/"


class Listing:
    def __init__(self, response):
        self.status_code=response.status
        self.headers=response.headers
        self.data=response.read()

    def json(self):
        return json.loads(self.data)


class VerifiedConnection:
    def __init__(self):
        target=urlsplit(getproxies().get("https",""))
        if (target.scheme!="http" or target.hostname not in ("127.0.0.1","localhost","::1")
                or not target.port or target.username or target.password):
            raise RuntimeError("expected the configured loopback proxy")
        self.proxy=target
        self.client=self
        self.session=None
        self.context=ssl.create_default_context()
        self.context.set_alpn_protocols(["http/1.1"])

    def close(self):
        if self.session:
            self.session.close()
        self.session=None

    def connect(self):
        # Handshakes can fail at the local tunnel. No API credentials or
        # application payload are sent in this loop.
        self.close()
        for attempt in range(6):
            client=http.client.HTTPSConnection(self.proxy.hostname,self.proxy.port,
                                               context=self.context,timeout=12)
            client.set_tunnel(HOST,443)
            try:
                client.connect()
                client.auto_open=0
                self.session=client
                return
            except (OSError,http.client.HTTPException):
                client.close()
                if attempt==5:
                    raise RuntimeError("TLS preflight unavailable") from None
                time.sleep(1+attempt/2)

    def get(self,url,*,headers,timeout):
        if url!=BASE+"models":
            raise RuntimeError("unexpected preflight URL")
        if not self.session or not self.session.sock:
            self.connect()
        try:
            self.session.sock.settimeout(timeout)
            self.session.request("GET","/v1/models",headers={**headers,"Host":HOST})
            with self.session.getresponse() as response:
                data=Listing(response)
            if not self.session.sock:
                raise OSError("GET ended channel")
            return data
        except (OSError,http.client.HTTPException):
            self.close()
            raise httpx.TransportError("model preflight connection failed") from None

    @contextmanager
    def open(self,request,timeout):
        if request.get_method()!="POST" or request.full_url!=BASE+"responses":
            raise RuntimeError("unexpected generation endpoint")
        if not self.session or not self.session.sock:
            raise RuntimeError("missing verified connection")
        self.session.sock.settimeout(timeout)
        self.session.request("POST","/v1/responses",body=request.data,
                             headers={**dict(request.header_items()),"Host":HOST})
        with self.session.getresponse() as response:
            if response.status!=200:
                raise HTTPError(request.full_url,response.status,"stopped",{},response)
            yield response
