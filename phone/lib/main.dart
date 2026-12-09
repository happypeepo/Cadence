import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:mobile_scanner/mobile_scanner.dart';
import 'package:record/record.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'link.dart';
import 'pairing.dart';

const _pairingKey = 'pairing';
const _languages = {
  null: 'Auto', 'en': 'English', 'fr': 'French', 'de': 'German', 'it': 'Italian', 'es': 'Spanish',
  'pt': 'Portuguese', 'el': 'Greek', 'nl': 'Dutch', 'pl': 'Polish', 'zh': 'Chinese', 'ja': 'Japanese',
  'ko': 'Korean', 'vi': 'Vietnamese', 'ar': 'Arabic',
};
const _commands = {'new_line': 'New line', 'delete_that': 'Delete that', 'undo': 'Undo', 'send': 'Send'};

void main() => runApp(const CadenceApp());

class CadenceApp extends StatelessWidget {
  const CadenceApp({super.key});

  @override
  Widget build(BuildContext context) => MaterialApp(
        title: 'Cadence',
        theme: ThemeData(colorSchemeSeed: Colors.indigo, useMaterial3: true),
        darkTheme: ThemeData(colorSchemeSeed: Colors.indigo, brightness: Brightness.dark, useMaterial3: true),
        home: const Root(),
      );
}

/// Shows pairing until a Mac is paired, then the remote.
class Root extends StatefulWidget {
  const Root({super.key});
  @override
  State<Root> createState() => _RootState();
}

class _RootState extends State<Root> {
  Pairing? _pairing;
  bool _loaded = false;

  @override
  void initState() {
    super.initState();
    SharedPreferences.getInstance().then((prefs) {
      final saved = prefs.getString(_pairingKey);
      setState(() {
        _pairing = saved == null ? null : Pairing.fromJson(saved);
        _loaded = true;
      });
    });
  }

  Future<void> _setPairing(Pairing? p) async {
    final prefs = await SharedPreferences.getInstance();
    p == null ? await prefs.remove(_pairingKey) : await prefs.setString(_pairingKey, p.toJson());
    setState(() => _pairing = p);
  }

  @override
  Widget build(BuildContext context) {
    if (!_loaded) return const Scaffold(body: Center(child: CircularProgressIndicator()));
    final p = _pairing;
    return p == null
        ? PairScreen(onPaired: _setPairing)
        : RemoteScreen(key: ValueKey(p.fingerprint), pairing: p, onUnpair: () => _setPairing(null));
  }
}

class PairScreen extends StatefulWidget {
  final ValueChanged<Pairing> onPaired;
  const PairScreen({super.key, required this.onPaired});
  @override
  State<PairScreen> createState() => _PairScreenState();
}

class _PairScreenState extends State<PairScreen> {
  final _code = TextEditingController();
  String? _error;

  void _use(String text) {
    try {
      widget.onPaired(Pairing.parse(text));
    } on FormatException catch (e) {
      setState(() => _error = e.message);
    }
  }

  Future<void> _scan() async {
    final text = await Navigator.of(context).push<String>(MaterialPageRoute(builder: (_) => const ScanPage()));
    if (text != null) _use(text);
  }

  @override
  Widget build(BuildContext context) => Scaffold(
        appBar: AppBar(title: const Text('Pair with your Mac')),
        body: ListView(padding: const EdgeInsets.all(24), children: [
          const Text('On your Mac, run the Cadence receiver. It shows a QR code.'),
          const SizedBox(height: 24),
          FilledButton.icon(onPressed: _scan, icon: const Icon(Icons.qr_code_scanner), label: const Text('Scan QR code')),
          const SizedBox(height: 32),
          TextField(
            controller: _code,
            decoration: InputDecoration(labelText: 'Or paste the pairing code', errorText: _error, border: const OutlineInputBorder()),
            maxLines: 3,
            autocorrect: false,
          ),
          const SizedBox(height: 12),
          OutlinedButton(onPressed: () => _use(_code.text), child: const Text('Pair')),
        ]),
      );
}

class ScanPage extends StatefulWidget {
  const ScanPage({super.key});
  @override
  State<ScanPage> createState() => _ScanPageState();
}

class _ScanPageState extends State<ScanPage> {
  bool _done = false;

  @override
  Widget build(BuildContext context) => Scaffold(
        appBar: AppBar(title: const Text('Scan the code on your Mac')),
        body: MobileScanner(onDetect: (capture) {
          final value = capture.barcodes.firstOrNull?.rawValue;
          if (_done || value == null || !value.startsWith('cadence://')) return;
          _done = true;
          Navigator.of(context).pop(value);
        }),
      );
}

class Utterance {
  final String id;
  String? text;
  bool partial = false; // text so far, sent while still talking; the final transcript replaces it
  String? error;
  double? latency;
  final held = Stopwatch()..start(); // button down to release
  final sinceRelease = Stopwatch(); // release to transcript: what the user waits for
  int? releaseToTextMs;
  Utterance(this.id);
}

class RemoteScreen extends StatefulWidget {
  final Pairing pairing;
  final VoidCallback onUnpair;
  const RemoteScreen({super.key, required this.pairing, required this.onUnpair});
  @override
  State<RemoteScreen> createState() => _RemoteScreenState();
}

class _RemoteScreenState extends State<RemoteScreen> {
  final _recorder = AudioRecorder();
  final _utterances = <Utterance>[];
  CadenceLink? _link;
  StreamSubscription? _sub;
  String _status = 'Connecting…';
  bool _connecting = false;
  String? _language;
  DateTime? _pressedAt;
  bool _holding = false;

  @override
  void initState() {
    super.initState();
    _connect();
  }

  @override
  void dispose() {
    _sub?.cancel();
    _link?.close();
    _recorder.dispose();
    super.dispose();
  }

  Future<void> _connect() async {
    if (_connecting) return;
    setState(() {
      _connecting = true;
      _status = 'Connecting to ${widget.pairing.name}…';
    });
    try {
      final link = await CadenceLink.connect(widget.pairing, device: Platform.operatingSystem);
      _sub = link.messages.listen(_onMessage);
      link.closed.then((c) {
        if (mounted && _link == link) {
          setState(() {
            _link = null;
            _status = c.toString();
          });
        }
      });
      setState(() {
        _link = link;
        _status = '${link.welcome['name']} · ${link.welcome['engine']}';
      });
    } catch (e) {
      setState(() => _status = e is LinkClosed ? e.toString() : "Can't reach ${widget.pairing.name}. Same Wi-Fi?");
    } finally {
      if (mounted) setState(() => _connecting = false);
    }
  }

  void _onMessage(MacMessage m) {
    switch (m['type']) {
      case 'partial':
        final u = _utterances.where((u) => u.id == m['id']).firstOrNull;
        if (u != null && u.releaseToTextMs == null) {
          setState(() {
            u.text = m['text'];
            u.partial = true;
          });
        }
      case 'transcript':
      case 'error':
        final u = _utterances.where((u) => u.id == m['id']).firstOrNull;
        if (u == null) {
          if (m['type'] == 'error') _snack(m['message']);
          return;
        }
        u.sinceRelease.stop();
        u.releaseToTextMs = u.sinceRelease.elapsedMilliseconds;
        debugPrint('cadence_metric ${jsonEncode({
          'id': u.id, 'type': m['type'], 'held_ms': u.held.elapsedMilliseconds,
          'release_to_text_ms': u.releaseToTextMs, 'audio_s': m['audio_s'], 'mac_latency_s': m['latency_s'],
        })}');
        setState(() {
          u.text = m['text'];
          u.partial = false;
          u.error = m['type'] == 'error' ? m['message'] : null;
          u.latency = (m['latency_s'] as num?)?.toDouble();
        });
      case 'ack':
        _snack('${_commands[m['name']] ?? m['name']} sent');
    }
  }

  void _snack(String text) =>
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(text), duration: const Duration(seconds: 1)));

  bool get _talking => _link?.talking ?? false;

  Future<void> _start() async {
    final link = _link;
    if (link == null || link.talking) return;
    if (!await _recorder.hasPermission()) {
      _snack('Cadence needs the microphone. Allow it in Settings.');
      return;
    }
    final audio = await _recorder.startStream(const RecordConfig(
      encoder: AudioEncoder.pcm16bits, sampleRate: 16000, numChannels: 1,
      echoCancel: true, noiseSuppress: true,
    ));
    final id = link.startTalking(audio, language: _language);
    setState(() => _utterances.insert(0, Utterance(id)));
  }

  Future<void> _stop() async {
    final u = _utterances.firstOrNull;
    u?.held.stop();
    u?.sinceRelease.start();
    await _recorder.stop(); // flushes and closes the audio stream
    await _link?.stopTalking();
    if (mounted) setState(() {});
  }

  // Hold to talk, or tap to start and tap again to send (works with screen readers).
  Future<void> _down() async {
    _pressedAt = DateTime.now();
    if (_talking) return;
    _holding = true;
    await _start();
  }

  Future<void> _up() async {
    final held = _pressedAt != null && DateTime.now().difference(_pressedAt!) > const Duration(milliseconds: 400);
    if (_talking && (held || !_holding)) await _stop();
    _holding = false;
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final connected = _link != null;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Cadence'),
        actions: [
          PopupMenuButton<String>(
            onSelected: (v) => v == 'unpair' ? widget.onUnpair() : null,
            itemBuilder: (_) => const [PopupMenuItem(value: 'unpair', child: Text('Unpair this Mac'))],
          ),
        ],
      ),
      body: SafeArea(
        child: Column(children: [
          ListTile(
            leading: Icon(connected ? Icons.laptop_mac : Icons.link_off, color: connected ? scheme.primary : scheme.error),
            title: Text(_status),
            trailing: connected || _connecting ? null : TextButton(onPressed: _connect, child: const Text('Retry')),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16),
            child: DropdownButtonFormField<String?>(
              initialValue: _language,
              decoration: const InputDecoration(labelText: 'Language', border: OutlineInputBorder()),
              items: [for (final e in _languages.entries) DropdownMenuItem(value: e.key, child: Text(e.value))],
              onChanged: _talking ? null : (v) => setState(() => _language = v),
            ),
          ),
          Expanded(
            child: _utterances.isEmpty
                ? Center(child: Text(connected ? 'Hold the button and speak.' : '', style: TextStyle(color: scheme.outline)))
                : ListView.builder(
                    itemCount: _utterances.length,
                    itemBuilder: (_, i) {
                      final u = _utterances[i];
                      return ListTile(
                        title: Text(u.error ?? (u.partial ? '${u.text} …' : u.text) ?? '…',
                            style: TextStyle(color: u.error != null ? scheme.error : u.partial ? scheme.outline : null)),
                        subtitle: u.releaseToTextMs == null
                            ? null
                            : Text('${u.releaseToTextMs} ms after release'
                                '${u.latency == null ? '' : ' · ${(u.latency! * 1000).round()} ms on the Mac'}'),
                      );
                    },
                  ),
          ),
          Wrap(spacing: 8, children: [
            for (final e in _commands.entries)
              OutlinedButton(onPressed: connected ? () => _link!.command(e.key) : null, child: Text(e.value)),
          ]),
          const SizedBox(height: 16),
          Semantics(
            button: true,
            label: _talking ? 'Stop and send' : 'Start talking',
            onTap: connected ? () => _talking ? _stop() : _start() : null,
            excludeSemantics: true,
            child: Listener(
              onPointerDown: connected ? (_) => _down() : null,
              onPointerUp: connected ? (_) => _up() : null,
              child: AnimatedContainer(
                duration: const Duration(milliseconds: 120),
                width: 120,
                height: 120,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: !connected ? scheme.surfaceContainerHighest : _talking ? scheme.error : scheme.primary,
                ),
                child: Icon(_talking ? Icons.stop : Icons.mic, size: 56,
                    color: !connected ? scheme.outline : _talking ? scheme.onError : scheme.onPrimary),
              ),
            ),
          ),
          const SizedBox(height: 24),
        ]),
      ),
    );
  }
}
