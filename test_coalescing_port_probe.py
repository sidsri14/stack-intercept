"""Port preflight must allow stopped Linux fixtures without stealing listeners."""

import os
import socket
import threading
import unittest

from test_coalescing import check_proxy_port_available


class PortProbeTests(unittest.TestCase):
    def test_live_listener_is_rejected(self):
        with socket.socket() as listener:
            if os.name != "nt":
                listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            with self.assertRaises(OSError):
                check_proxy_port_available(listener.getsockname()[1])

    @unittest.skipIf(os.name == "nt", "Unix TIME_WAIT and SO_REUSEADDR semantics")
    def test_closed_listener_time_wait_is_reusable(self):
        with socket.socket() as server:
            server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            server.bind(("127.0.0.1", 0))
            port = server.getsockname()[1]
            server.listen()

            def close_connection():
                connection, _ = server.accept()
                connection.close()

            thread = threading.Thread(target=close_connection, daemon=True)
            thread.start()
            with socket.create_connection(("127.0.0.1", port), timeout=2) as client:
                self.assertEqual(client.recv(1), b"")
            thread.join(timeout=2)
            self.assertFalse(thread.is_alive())

        # Reproduce the original false positive before checking the fixed path.
        with socket.socket() as ordinary:
            with self.assertRaises(OSError):
                ordinary.bind(("127.0.0.1", port))
        check_proxy_port_available(port)


if __name__ == "__main__":
    unittest.main()
