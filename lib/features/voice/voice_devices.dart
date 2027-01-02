import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

class VoiceDevices extends StatefulWidget {
  const VoiceDevices({super.key});

  @override
  State<VoiceDevices> createState() => _VoiceDevicesState();
}

class _VoiceDevicesState extends State<VoiceDevices> {
  List<MediaDeviceInfo> _devices = [];
  String? _error, _input, _output;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  Future<void> _refresh() async {
    try {
      final devices = await navigator.mediaDevices.enumerateDevices();
      if (!mounted) return;
      setState(() {
        _error = null;
        _devices = devices
            .where(
              (device) =>
                  device.kind == 'audioinput' || device.kind == 'audiooutput',
            )
            .toList();
      });
    } on Object {
      if (mounted) setState(() => _error = '无法读取音频设备');
    }
  }

  Future<void> _select(String id, bool input) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      if (input) {
        await Helper.selectAudioInput(id);
      } else if (Platform.isAndroid && id == 'bluetooth') {
        const channel = MethodChannel('com.qqectomy.app/voice');
        final allowed = await channel.invokeMethod<bool>('bluetooth');
        if (!mounted) return;
        if (allowed != true) {
          setState(() => _error = '未授权蓝牙设备访问');
          return;
        }
        await _refresh();
        if (!mounted) return;
        if (!_devices.any((device) => device.deviceId == id)) {
          setState(() => _error = '未发现蓝牙耳机，请连接后刷新');
          return;
        }
        await Helper.selectAudioOutput(id);
      } else {
        await Helper.selectAudioOutput(id);
      }
      if (mounted) {
        setState(() {
          if (input) {
            _input = id;
          } else {
            _output = id;
          }
        });
      }
    } on Object {
      if (mounted) setState(() => _error = '切换失败，请确认设备可用');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final outputs = {
      for (final device in _devices)
        if (device.kind == 'audiooutput') device.deviceId: device.label,
      if (Platform.isAndroid) 'bluetooth': '蓝牙耳机',
    };
    final inputs = {
      for (final device in _devices)
        if (device.kind == 'audioinput') device.deviceId: device.label,
    };
    Widget choice(MapEntry<String, String> device, bool input) {
      final label = switch (device.key) {
        'speaker' => '扬声器',
        'earpiece' => '听筒',
        'wired-headset' => '有线耳机',
        _ => device.value.isEmpty ? '系统默认' : device.value,
      };
      return ChoiceChip(
        avatar: Icon(
          input ? Icons.mic_none : Icons.volume_up_outlined,
          size: 16,
        ),
        label: Text(label, overflow: TextOverflow.ellipsis),
        selected: (input ? _input : _output) == device.key,
        onSelected: _busy ? null : (_) => _select(device.key, input),
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            const Expanded(child: Text('音频设备')),
            IconButton(
              tooltip: '刷新设备',
              onPressed: _busy ? null : _refresh,
              icon: const Icon(Icons.refresh),
            ),
          ],
        ),
        Wrap(
          spacing: 6,
          children: [for (final entry in outputs.entries) choice(entry, false)],
        ),
        Wrap(
          spacing: 6,
          children: [for (final entry in inputs.entries) choice(entry, true)],
        ),
        if (_error != null)
          Text(
            _error!,
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
      ],
    );
  }
}
