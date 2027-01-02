import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'voice_devices.dart';
import 'voice_quality.dart';
import 'voice_session.dart';

Future<void> dialVoice(
  BuildContext context,
  VoiceSession session,
  String cid,
) async {
  if (session.active) {
    ScaffoldMessenger.of(context)
        .showSnackBar(const SnackBar(content: Text('已有通话，请先挂断')));
    return;
  }
  final group = cid.startsWith('grp:');
  Map<String, dynamic> snapshot = {};
  try {
    snapshot = await session.history(cid);
  } on Object {
    if (context.mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(const SnackBar(content: Text('无法读取通话记录')));
    }
  }
  if (!context.mounted) return;
  final room = snapshot['room'] as String?;
  final calls = (snapshot['calls'] as List? ?? [])
      .whereType<Map<String, dynamic>>();
  var selectedProfile = session.profile;
  final ok = await showDialog<bool>(
    context: context,
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, setModalState) => AlertDialog(
        title: Text(group ? '群语音房' : '语音通话'),
        scrollable: true,
        content: SizedBox(
          width: 350,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              const Text('点对点加密直连，已启用 48kHz Opus + RED 弱网抗丢包。'),
              if (group)
                const Padding(
                  padding: EdgeInsets.only(top: 4),
                  child: Text('最多 6 人。直连失败时，在线成员可能代转加密音频。'),
                ),
              if (room != null)
                const Padding(
                  padding: EdgeInsets.only(top: 4),
                  child: Text('有人正在通话，可以直接加入。'),
                ),
              const SizedBox(height: 10),
              Text(
                '通话音质模式',
                style: Theme.of(ctx).textTheme.labelMedium,
              ),
              const SizedBox(height: 6),
              Wrap(
                spacing: 6,
                runSpacing: 6,
                children: [
                  for (final p in VoiceQualityProfile.values)
                    ChoiceChip(
                      label: Text(p.label),
                      selected: selectedProfile == p,
                      onSelected: (_) =>
                          setModalState(() => selectedProfile = p),
                    ),
                ],
              ),
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: Text(
                  selectedProfile.description,
                  style: Theme.of(ctx).textTheme.bodySmall,
                ),
              ),
              if (calls.isNotEmpty) ...[
                const Divider(),
                Text('本机最近通话', style: Theme.of(ctx).textTheme.labelMedium),
                for (final item in calls)
                  _CallRow(item, () => Navigator.pop(ctx, true)),
              ],
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(
              room != null
                  ? '加入语音房'
                  : group
                  ? '开启语音房'
                  : '呼叫',
            ),
          ),
        ],
      ),
    ),
  );
  if (ok == true && context.mounted) {
    await session.start(cid, room: room, overrideProfile: selectedProfile);
  }
}

Color _gradeColor(VoiceSignalGrade grade) => switch (grade) {
  VoiceSignalGrade.good => const Color(0xFF22C55E),
  VoiceSignalGrade.fair => const Color(0xFFF59E0B),
  VoiceSignalGrade.poor => const Color(0xFFEF4444),
};

class _CallRow extends StatelessWidget {
  const _CallRow(this.item, this.redial);
  final Map<String, dynamic> item;
  final VoidCallback redial;

  @override
  Widget build(BuildContext context) {
    final time = DateTime.fromMillisecondsSinceEpoch(
      (item['started'] as int) * 1000,
    );
    final outgoing = item['outgoing'] == true;
    final label = switch (item['status']) {
      'missed' => '未接来电',
      'unanswered' => '呼出未接通',
      'failed' => '连接失败',
      _ => formatCallDuration(item['seconds'] as int),
    };
    return ListTile(
      contentPadding: EdgeInsets.zero,
      dense: true,
      leading: Icon(
        outgoing ? Icons.call_made : Icons.call_received,
        color: item['status'] == 'missed'
            ? Theme.of(context).colorScheme.error
            : null,
      ),
      title: Text(label),
      subtitle: Text(time.toString().substring(0, 16)),
      trailing: IconButton(
        tooltip: '回拨',
        icon: const Icon(Icons.call_outlined),
        onPressed: redial,
      ),
    );
  }
}

class VoiceOverlay extends StatelessWidget {
  const VoiceOverlay({super.key});

  @override
  Widget build(BuildContext context) => Overlay(
    initialEntries: [
      OverlayEntry(
        builder: (_) =>
            const Positioned(top: 0, left: 0, right: 0, child: VoiceBar()),
      ),
    ],
  );
}

class VoiceBar extends ConsumerWidget {
  const VoiceBar({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final call = ref.watch(voiceProvider);
    if (call == null) return const SizedBox.shrink();
    return ListenableBuilder(
      listenable: call,
      builder: (context, _) {
        if (!call.active && call.error == null) return const SizedBox.shrink();
        final colors = Theme.of(context).colorScheme;
        return SafeArea(
          child: Padding(
            padding: const EdgeInsets.all(8),
            child: Material(
              color: colors.surfaceContainerHighest,
              borderRadius: BorderRadius.circular(24),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 6,
                ),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Row(
                      children: [
                        if (call.connected)
                          Padding(
                            padding: const EdgeInsets.only(right: 8),
                            child: Icon(
                              Icons.circle,
                              size: 10,
                              color: _gradeColor(call.overallGrade),
                            ),
                          ),
                        Expanded(
                          child: Column(
                            mainAxisSize: MainAxisSize.min,
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              if (call.active)
                                Text(
                                  call.title,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: const TextStyle(
                                    fontWeight: FontWeight.w600,
                                  ),
                                ),
                              Text(
                                call.error ?? call.status,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: Theme.of(context).textTheme.bodySmall,
                              ),
                            ],
                          ),
                        ),
                        if (call.active && !call.busy && !call.ringing)
                          IconButton(
                            tooltip: '音质、成员音量与设备',
                            onPressed: call.toggleDetails,
                            icon: Icon(
                              call.details ? Icons.expand_less : Icons.tune,
                            ),
                          ),
                        if (call.ringing)
                          IconButton(
                            tooltip: '接听',
                            onPressed: call.busy ? null : call.accept,
                            icon: const Icon(Icons.call, color: Colors.green),
                          )
                        else if (call.active && !call.busy) ...[
                          IconButton(
                            tooltip: call.muted || call.deafened
                                ? '取消静音'
                                : '静音麦克风',
                            onPressed: call.toggleMute,
                            icon: Icon(
                              call.muted || call.deafened
                                  ? Icons.mic_off
                                  : Icons.mic,
                              color: call.muted || call.deafened
                                  ? colors.error
                                  : null,
                            ),
                          ),
                          IconButton(
                            tooltip: call.deafened ? '取消闭耳' : '一键闭耳（静音收发）',
                            onPressed: () => unawaited(call.toggleDeafen()),
                            icon: Icon(
                              call.deafened
                                  ? Icons.headset_off
                                  : Icons.headphones_outlined,
                              color: call.deafened ? colors.error : null,
                            ),
                          ),
                        ],
                        IconButton(
                          tooltip: call.active ? '挂断' : '关闭',
                          onPressed: () => call.end(),
                          icon: Icon(
                            call.active ? Icons.call_end : Icons.close,
                            color: colors.error,
                          ),
                        ),
                      ],
                    ),
                    if (call.ringing && call.group)
                      const Text('加入后可能代转加密音频，增加流量和耗电。'),
                    if (call.details)
                      ConstrainedBox(
                        constraints: BoxConstraints(
                          maxHeight: MediaQuery.sizeOf(context).height * 0.52,
                        ),
                        child: SingleChildScrollView(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              const Divider(height: 12),
                              Row(
                                children: [
                                  Text(
                                    '实时音质档位',
                                    style: Theme.of(
                                      context,
                                    ).textTheme.labelMedium,
                                  ),
                                  const SizedBox(width: 8),
                                  Expanded(
                                    child: Text(
                                      call.profile.description,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: Theme.of(
                                        context,
                                      ).textTheme.bodySmall,
                                    ),
                                  ),
                                ],
                              ),
                              const SizedBox(height: 6),
                              Wrap(
                                spacing: 6,
                                runSpacing: 4,
                                children: [
                                  for (final p in VoiceQualityProfile.values)
                                    ChoiceChip(
                                      visualDensity: VisualDensity.compact,
                                      label: Text(p.shortLabel),
                                      selected: call.profile == p,
                                      onSelected: (_) =>
                                          unawaited(call.setProfile(p)),
                                    ),
                                ],
                              ),
                              const SizedBox(height: 4),
                              for (final peer in call.participants)
                                _PeerQualityTile(call: call, peer: peer),
                              const Divider(height: 12),
                              const VoiceDevices(),
                            ],
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
        );
      },
    );
  }
}

class _PeerQualityTile extends StatelessWidget {
  const _PeerQualityTile({required this.call, required this.peer});

  final VoiceSession call;
  final String peer;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final online = call.online(peer);
    final rtt = call.latency(peer);
    final jit = call.jitter(peer);
    final lossPct = call.lossPercent(peer);
    final kbps = call.bitrateKbps(peer);
    final vol = call.peerVolume(peer);
    final path = call.via(peer) != null
        ? '经 ${call.nameOf(call.via(peer)!)} 转发'
        : switch (call.candidateType(peer)) {
            'host' => '局域网直连',
            'srflx' || 'prflx' => '公网直连',
            'relay' => 'TURN 中继',
            _ => online ? '直连' : '连接中',
          };
    final metrics = online
        ? [
            path,
            if (rtt > 0) '${rtt}ms',
            if (jit > 0) '抖动${jit}ms',
            if (lossPct > 0) '丢包$lossPct%',
            '${kbps}k',
            if (call.redActive(peer)) 'RED',
          ].join(' · ')
        : path;

    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                call.speaking(peer) ? Icons.graphic_eq : Icons.person_outline,
                size: 18,
                color: call.speaking(peer)
                    ? colors.primary
                    : (online ? _gradeColor(call.signalGrade(peer)) : null),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      call.nameOf(peer),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(fontWeight: FontWeight.w500),
                    ),
                    Text(
                      metrics,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                  ],
                ),
              ),
              IconButton(
                visualDensity: VisualDensity.compact,
                tooltip: vol <= 0.01 ? '取消静音该队友' : '单独静音该队友',
                icon: Icon(
                  vol <= 0.01 ? Icons.volume_off : Icons.volume_up_outlined,
                  size: 18,
                  color: vol <= 0.01 ? colors.error : null,
                ),
                onPressed: () => unawaited(
                  call.setPeerVolume(peer, vol <= 0.01 ? 1.0 : 0.0),
                ),
              ),
            ],
          ),
          if (online)
            Row(
              children: [
                const SizedBox(width: 24),
                Expanded(
                  child: SliderTheme(
                    data: SliderTheme.of(context).copyWith(
                      trackHeight: 2.5,
                      thumbShape: const RoundSliderThumbShape(
                        enabledThumbRadius: 6,
                      ),
                      overlayShape: const RoundSliderOverlayShape(
                        overlayRadius: 12,
                      ),
                    ),
                    child: Slider(
                      value: vol,
                      min: 0.0,
                      max: 2.0,
                      divisions: 20,
                      onChanged: (v) => unawaited(call.setPeerVolume(peer, v)),
                    ),
                  ),
                ),
                SizedBox(
                  width: 40,
                  child: Text(
                    '${(vol * 100).round()}%',
                    textAlign: TextAlign.right,
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
              ],
            ),
        ],
      ),
    );
  }
}
