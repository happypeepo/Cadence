import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';

import 'pairing.dart';

/// Messages from the Mac, as decoded JSON. `type` is one of welcome | transcript | ack | error.
typedef MacMessage = Map<String, dynamic>;

class LinkClosed implements Exception {
  final int? code;
  final String? reason;
  LinkClosed(this.code, this.reason);
  @override
  String toString() => switch (code) {
        4001 => 'The Mac rejected this phone. Pair again.',
        4002 => 'App and Mac speak different protocol versions.',
        _ => 'Disconnected${code != null ? ' ($code)' : ''}${reason?.isNotEmpty == true ? ': $reason' : ''}',
      };
}

/// One connection to the Mac (docs/phone-protocol.md). Pure dart:io so tests can run it against the receiver.
class CadenceLink {
  final WebSocket _ws;
  final MacMessage welcome;
  final _messages = StreamController<MacMessage>.broadcast();
  final _closed = Completer<LinkClosed>();
  StreamSubscription<Uint8List>? _audio;
  Completer<void>? _audioDone;
  String? _utterance;
  int _seq = 0;

  CadenceLink._(this._ws, this.welcome);

  /// Messages after the welcome.
  Stream<MacMessage> get messages => _messages.stream;

  /// Completes when the connection ends, for any reason.
  Future<LinkClosed> get closed => _closed.future;

  bool get talking => _utterance != null;

  static Future<CadenceLink> connect(Pairing p, {String device = 'phone', Duration timeout = const Duration(seconds: 8)}) async {
    // Trust exactly one certificate: the one whose fingerprint was in the QR code. No CA, no hostname check.
    final client = HttpClient(context: SecurityContext(withTrustedRoots: false))
      ..connectionTimeout = timeout
      ..badCertificateCallback = (cert, host, port) => sha256.convert(cert.der).toString() == p.fingerprint;
    final ws = await WebSocket.connect(p.url.toString(), customClient: client).timeout(timeout);
    ws.pingInterval = const Duration(seconds: 10);

    final incoming = StreamIterator(ws);
    ws.add(jsonEncode({'type': 'hello', 'v': Pairing.protocolVersion, 'token': p.token, 'device': device}));
    if (!await incoming.moveNext().timeout(timeout)) {
      throw LinkClosed(ws.closeCode, ws.closeReason);
    }
    final welcome = jsonDecode(incoming.current as String) as MacMessage;
    if (welcome['type'] != 'welcome') {
      await ws.close();
      throw LinkClosed(null, 'unexpected ${welcome['type']}');
    }
    final link = CadenceLink._(ws, welcome);
    link._pump(incoming);
    return link;
  }

  Future<void> _pump(StreamIterator iterator) async {
    try {
      while (await iterator.moveNext()) {
        final m = iterator.current;
        if (m is String) _messages.add(jsonDecode(m) as MacMessage);
      }
    } catch (_) {
      // falls through to closed
    }
    await _audio?.cancel();
    _utterance = null;
    if (!_closed.isCompleted) _closed.complete(LinkClosed(_ws.closeCode, _ws.closeReason));
    await _messages.close();
  }

  /// Starts an utterance and streams [audio] (PCM16 LE, mono, 16 kHz) into it until [stopTalking].
  /// Returns the utterance id; its transcript arrives on [messages] with the same `id`.
  String startTalking(Stream<Uint8List> audio, {String? language}) {
    if (_utterance != null) throw StateError('already talking');
    final id = 'u${DateTime.now().millisecondsSinceEpoch}-${_seq++}';
    _utterance = id;
    _ws.add(jsonEncode({'type': 'ptt_down', 'id': id, 'language': language}));
    final done = _audioDone = Completer<void>();
    _audio = audio.listen((chunk) {
      if (_utterance == id) _ws.add(chunk);
    }, onDone: () {
      if (!done.isCompleted) done.complete();
    });
    return id;
  }

  /// Ends the current utterance. Stop the recorder first: the tail of [audio] it flushes is still sent,
  /// waiting up to [flush] for the stream to close.
  Future<void> stopTalking({Duration flush = const Duration(milliseconds: 500)}) async {
    final id = _utterance;
    if (id == null) return;
    await _audioDone?.future.timeout(flush, onTimeout: () {});
    await _audio?.cancel();
    _audio = null;
    _utterance = null;
    _ws.add(jsonEncode({'type': 'ptt_up', 'id': id}));
  }

  void command(String name) => _ws.add(jsonEncode({'type': 'command', 'name': name}));

  Future<void> close() async {
    await _audio?.cancel();
    await _ws.close();
  }
}
