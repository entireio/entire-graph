"""Packets of one connection and the keys they are sent with."""


class Packetizer:
    REKEY_PACKETS = 2**29
    REKEY_BYTES = 2**29
    REKEY_PACKETS_OVERFLOW_MAX = 2**29

    def __init__(self, socket):
        self.socket = socket
        self.sent_packets = 0
        self.sent_bytes = 0
        self.rekey_packets = self.REKEY_PACKETS
        self.rekey_bytes = self.REKEY_BYTES
        self.packets_overflow = 0
        self.need_rekey_flag = False

    def need_rekey(self):
        """Whether to rekey: too many packets were sent with one key."""
        return self.need_rekey_flag

    def send(self, data):
        self.socket.sendall(data)
        self.sent_packets += 1
        self.sent_bytes += len(data)
        if self.sent_packets >= self.rekey_packets:
            self.trigger_rekey()
        if self.sent_bytes >= self.rekey_bytes:
            self.trigger_rekey()

    def trigger_rekey(self):
        self.need_rekey_flag = True


class Channel:
    WINDOW_SIZE = 2**21

    def __init__(self, packetizer: Packetizer):
        self.packetizer = packetizer
        self.in_window_size = self.WINDOW_SIZE
        self.out_window_size = 0
        self.window_threshold = self.WINDOW_SIZE // 10
        self.window_sofar = 0

    def window_adjust(self, message):
        """The other side adjusts the size of our channel window."""
        self.out_window_size += message.get_int()

    def check_add_window(self, count):
        self.window_sofar += count
        if self.window_sofar <= self.window_threshold:
            return 0
        self.window_sofar = 0
        return count
