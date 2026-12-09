import 'dart:convert';

/// What the Mac's pairing QR code carries (docs/phone-protocol.md).
class Pairing {
  final String host;
  final int port;
  final String token;
  final String fingerprint; // SHA-256 of the Mac's TLS certificate (DER), lowercase hex
  final String name;

  const Pairing({required this.host, required this.port, required this.token, required this.fingerprint, required this.name});

  static const protocolVersion = 1;

  /// Parses `cadence://pair?v=1&host=…&port=…&token=…&fp=…&name=…`. Throws [FormatException].
  static Pairing parse(String text) {
    final uri = Uri.tryParse(text.trim());
    if (uri == null || uri.scheme != 'cadence' || uri.host != 'pair') {
      throw const FormatException('Not a Cadence pairing code');
    }
    final q = uri.queryParameters;
    if (q['v'] != '$protocolVersion') {
      throw FormatException('Pairing code is for protocol v${q['v']}; this app speaks v$protocolVersion');
    }
    final host = q['host'] ?? '';
    final port = int.tryParse(q['port'] ?? '');
    final token = q['token'] ?? '';
    final fp = (q['fp'] ?? '').toLowerCase();
    if (host.isEmpty) throw const FormatException('Missing host');
    if (port == null || port < 1 || port > 65535) throw const FormatException('Bad port');
    if (token.length < 32) throw const FormatException('Bad token');
    if (!RegExp(r'^[0-9a-f]{64}$').hasMatch(fp)) throw const FormatException('Bad certificate fingerprint');
    return Pairing(host: host, port: port, token: token, fingerprint: fp, name: q['name'] ?? host);
  }

  Uri get url => Uri(scheme: 'wss', host: host, port: port, path: '/v1');

  String toJson() => jsonEncode({'host': host, 'port': port, 'token': token, 'fp': fingerprint, 'name': name});

  static Pairing fromJson(String s) {
    final m = jsonDecode(s) as Map<String, dynamic>;
    return Pairing(host: m['host'], port: m['port'], token: m['token'], fingerprint: m['fp'], name: m['name']);
  }
}
