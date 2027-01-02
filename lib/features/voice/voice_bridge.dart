import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_webrtc/flutter_webrtc.dart';

String? chooseVoiceHost(
  String target,
  Map<String, int> direct,
  Map<String, Map<String, int>> routes,
  Set<String> tried,
) {
  final options = direct.keys
      .where(
        (key) =>
            key != target &&
            !tried.contains(key) &&
            routes[key]?.containsKey(target) == true,
      )
      .toList();
  options.sort((first, second) {
    int score(String host) => direct[host]! + routes[host]![target]!;
    final order = score(first).compareTo(score(second));
    return order == 0 ? first.compareTo(second) : order;
  });
  return options.firstOrNull;
}

class VoiceBridge {
  final _links = <String, RTCDataChannel>{};
  final _routes = <String, Map<String, int>>{};
  final _ports = <String, _LocalIcePort>{};
  final _starting = <String>{};
  final _tried = <String, Set<String>>{};
  final _expiry = <String, int>{};
  final _traffic = <String, int>{};
  int _second = 0;
  Map<String, int> _direct = {};
  bool _closed = false;

  Map<String, String> get hosts => {
    for (final entry in _ports.entries) entry.key: entry.value.host,
  };
  bool get forwarding =>
      _traffic.isNotEmpty &&
      DateTime.now().millisecondsSinceEpoch ~/ 1000 - _second < 2;

  Future<void> attach(String peer, RTCPeerConnection pc) async {
    final channel = await pc.createDataChannel(
      'voice-bridge',
      RTCDataChannelInit()
        ..negotiated = true
        ..id = 42
        ..ordered = false
        ..maxRetransmits = 0,
    );
    if (_closed) {
      await channel.close();
      return;
    }
    _links[peer] = channel;
    channel.onMessage = (message) {
      if (_links[peer] != channel || _closed) return;
      if (!message.isBinary) {
        if (message.text.length > 512) return;
        try {
          final raw = jsonDecode(message.text);
          if (raw is! Map || raw.length > 5) return;
          _routes[peer] = {
            for (final entry in raw.entries)
              if (_links.containsKey(entry.key) && entry.value is int)
                entry.key as String: (entry.value as int)
                    .clamp(0, 10000)
                    .toInt(),
          };
        } on FormatException {
          return;
        }
        return;
      }
      final bytes = message.binary;
      if (bytes.length < 77 || bytes.length > 1665) return;
      final other = String.fromCharCodes(bytes, 1, 65);
      if (peer == other || !_links.containsKey(other)) return;
      final packet = Uint8List.sublistView(bytes, 65);
      if (!_voicePacket(packet)) return;
      if (bytes[0] == 1 &&
          _direct.containsKey(other) &&
          _direct.containsKey(peer)) {
        final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
        if (_second != now) {
          _second = now;
          _traffic.clear();
        }
        final used = (_traffic[peer] ?? 0) + bytes.length;
        // 放宽至 192 KB/s 以覆盖 64~96kbps 高清 Opus + RED 双包冗余转发
        if (used > 196608) return;
        _traffic[peer] = used;
        _send(other, 2, peer, packet);
      } else if (bytes[0] == 2 && _ports[other]?.host == peer) {
        _ports[other]?.deliver(packet);
      }
    };
  }

  void _send(String via, int type, String peer, Uint8List packet) {
    final channel = _links[via];
    if (channel == null ||
        channel.state != RTCDataChannelState.RTCDataChannelOpen ||
        (channel.bufferedAmount ?? 0) > 32000) {
      return;
    }
    final bytes = Uint8List(65 + packet.length)
      ..[0] = type
      ..setRange(1, 65, peer.codeUnits)
      ..setRange(65, 65 + packet.length, packet);
    unawaited(
      channel
          .send(RTCDataChannelMessage.fromBinary(bytes))
          .catchError((Object _) {}),
    );
  }

  void update(Map<String, int> costs, int tick) {
    _direct = {
      for (final entry in costs.entries)
        if (!_ports.containsKey(entry.key) &&
            _links[entry.key]?.state == RTCDataChannelState.RTCDataChannelOpen)
          entry.key: entry.value,
    };
    if (tick % 2 == 0) {
      for (final peer in _direct.keys) {
        final message = RTCDataChannelMessage(jsonEncode(_direct));
        unawaited(_links[peer]!.send(message).catchError((Object _) {}));
      }
    }
    for (final peer in _ports.keys.toList()) {
      if (!_direct.containsKey(_ports[peer]!.host) ||
          (!costs.containsKey(peer) && tick >= _expiry[peer]!)) {
        _ports.remove(peer)?.close();
      }
    }
  }

  Future<void> bridge(String peer, RTCPeerConnection pc, int tick) async {
    if (_closed ||
        !_links.containsKey(peer) ||
        _ports.containsKey(peer) ||
        _starting.contains(peer)) {
      return;
    }
    final tried = _tried.putIfAbsent(peer, () => {});
    final host = chooseVoiceHost(peer, _direct, _routes, tried);
    if (host == null) return;
    _starting.add(peer);
    final link = _links[peer];
    try {
      final local = await pc.getLocalDescription();
      final remote = await pc.getRemoteDescription();
      if (local?.sdp == null || remote?.sdp == null) return;
      tried.add(host);
      final port = await _LocalIcePort.open(
        host,
        local!.sdp!,
        (packet) => _send(host, 1, peer, packet),
      );
      if (port == null) return;
      if (_closed || link != _links[peer]) {
        port.close();
        return;
      }
      _ports[peer] = port;
      _expiry[peer] = tick + 9;
      final mid = RegExp(
        r'^a=mid:([^\r\n]+)',
        multiLine: true,
      ).firstMatch(remote!.sdp!)?[1];
      await pc.addCandidate(
        RTCIceCandidate(
          'candidate:42 1 udp 16777215 ${port.socket.address.address} ${port.socket.port} typ relay',
          mid,
          0,
        ),
      );
    } on Object {
      if (link == _links[peer]) _ports.remove(peer)?.close();
    } finally {
      _starting.remove(peer);
    }
  }

  void remove(String peer) {
    _links.remove(peer)?.onMessage = null;
    _routes.remove(peer);
    _tried.remove(peer);
    _ports.remove(peer)?.close();
    _expiry.remove(peer);
    _direct.remove(peer);
    for (final target in _ports.keys.toList()) {
      if (_ports[target]!.host == peer) _ports.remove(target)?.close();
    }
  }

  void close() {
    _closed = true;
    for (final peer in _links.keys.toList()) {
      remove(peer);
    }
  }
}

bool _voicePacket(Uint8List bytes) {
  if (bytes.length < 12 || bytes.length > 1600) return false;
  final first = bytes.first;
  if (first >= 128 && first < 192) return true;
  if (first >= 20 && first <= 24 && bytes[1] == 254) return true;
  return first < 4 &&
      bytes.length >= 20 &&
      ByteData.sublistView(bytes).getUint32(4) == 0x2112a442;
}

class _LocalIcePort {
  final String host;
  final RawDatagramSocket socket;
  final int _rtcPort;
  bool _verified = false;
  _LocalIcePort(this.host, this.socket, this._rtcPort);

  static Future<_LocalIcePort?> open(
    String host,
    String sdp,
    void Function(Uint8List) forward,
  ) async {
    final candidates = RegExp(
      r'^a=candidate:\S+ 1 udp \d+ ([0-9.]+) (\d+) typ host',
      caseSensitive: false,
      multiLine: true,
    );
    for (final candidate in candidates.allMatches(sdp)) {
      final address = InternetAddress.tryParse(candidate[1]!);
      final port = int.tryParse(candidate[2]!);
      if (address == null ||
          address.isMulticast ||
          address.isLoopback ||
          address.address == '0.0.0.0' ||
          port == null ||
          port < 1024 ||
          port > 65535) {
        continue;
      }
      try {
        final socket = await RawDatagramSocket.bind(
          address,
          0,
          reuseAddress: false,
        );
        final result = _LocalIcePort(host, socket, port);
        socket.writeEventsEnabled = false;
        socket.listen((event) {
          if (event != RawSocketEvent.read) return;
          final datagram = socket.receive();
          if (datagram == null ||
              datagram.address != address ||
              datagram.port != port ||
              !_voicePacket(datagram.data)) {
            return;
          }
          if (datagram.data.first < 4) result._verified = true;
          if (result._verified) forward(datagram.data);
        }, onError: (Object _) => socket.close());
        return result;
      } on SocketException {
        continue;
      }
    }
    return null;
  }

  void deliver(Uint8List packet) {
    if (!_verified) return;
    try {
      socket.send(packet, socket.address, _rtcPort);
    } on SocketException {
      close();
    }
  }

  void close() => socket.close();
}
