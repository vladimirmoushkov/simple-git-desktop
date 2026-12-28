"""The packets of what Git's `upload-pack` and `receive-pack` answer, for the servers here that stop at a chosen byte of one.

A packet has its size in four hexadecimal digits, and once the pack (or the report of a push) may come, a byte that says
what it carries: 1 the pack, 2 a message for the person, 3 an error. How Git splits its messages into packets differs from
run to run, so a place in an answer has to be looked for in the packets.
"""
KINDS = {b"\1": "pack or report", b"\2": "message", b"\3": "error"}
# inside: in the first packet of the pack, after its first byte; after: when that packet is whole; before: when the packets
# before it are whole; further: one byte after that
PLACES = ["inside", "after", "before", "further", "half"]


def size_of(head):
    """How long the packet is that begins with these four bytes (a flush has no more than them)."""
    return max(int(head, 16), 4)


def kind_of(packet):
    return "flush" if len(packet) == 4 else KINDS.get(packet[4:5], "line")


def begins_the_pack(packet):
    # (one without content only says that the server is alive)
    return packet[4:5] == b"\1" and len(packet) > 5


def read_packet(stream):
    """The next whole packet; empty at the end."""
    head = stream.read(4)
    return head + stream.read(size_of(head) - 4) if len(head) == 4 else head


def part_of(packet, place):
    """How many bytes of the first packet of the pack go out."""
    return {"inside": max((5 + len(packet)) // 2, 6), "after": len(packet), "before": 0, "further": 1}[place]


def packets(answer):
    at = 0
    while at < len(answer):
        packet = answer[at:at + size_of(answer[at:at + 4])]
        yield at, packet
        at += len(packet)


def byte_to_stop_at(answer, place):
    """The byte of a whole answer that is `place`."""
    if place == "half":
        return len(answer) // 2
    return next(at + part_of(packet, place) for at, packet in packets(answer) if begins_the_pack(packet))


def say(packet, part):
    """In words, where the first `part` bytes of a packet end."""
    where = {0: "exactly before", len(packet): "exactly after"}.get(part, f"{part} bytes into")
    return f"{where} a packet ({kind_of(packet)}, {len(packet)} bytes)"


def describe(answer, byte):
    """In words, what is out when the bytes before `byte` of a whole answer are."""
    # (where one packet ends and the next begins, the one after it says more)
    where = next((say(packet, byte - at) for at, packet in packets(answer) if at <= byte < at + len(packet)), "its end")
    pack = next((at for at, packet in packets(answer) if begins_the_pack(packet)), len(answer))
    split = " ".join(str(len(packet)) for _, packet in packets(answer))
    return f"at byte {byte} of {len(answer)}, {where}, {'BEFORE THE PACK' if byte <= pack else 'the pack has begun'}; packets {split}"
