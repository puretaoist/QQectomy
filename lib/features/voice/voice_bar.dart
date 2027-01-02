import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'voice_session.dart';
import 'voice_devices.dart';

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
  final ok = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(group ? '群语音房' : '语音通话'),
      scrollable: true,
      content: SizedBox(
        width: 340,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('直连会向参与者暴露 IP，请保持应用在前台。'),
            if (group) const Text('最多 6 人。直连失败时，在线成员可能代转加密音频，增加流量与耗电。'),
            if (room != null) const Text('有人正在通话，可以加入。'),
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
  );
  if (ok == true && context.mounted) await session.start(cid, room: room);
}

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
                                style: Theme.of(context).textTheme.bodySmall,
                              ),
                            ],
                          ),
                        ),
                        if (call.active && !call.busy && !call.ringing)
                          IconButton(
                            tooltip: '设备与成员',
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
                        else if (call.active && !call.busy)
                          IconButton(
                            tooltip: call.muted ? '取消静音' : '静音',
                            onPressed: call.toggleMute,
                            icon: Icon(call.muted ? Icons.mic_off : Icons.mic),
                          ),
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
                          maxHeight: MediaQuery.sizeOf(context).height * 0.48,
                        ),
                        child: SingleChildScrollView(
                          child: Column(
                            children: [
                              for (final peer in call.participants)
                                ListTile(
                                  dense: true,
                                  leading: Icon(
                                    call.speaking(peer)
                                        ? Icons.graphic_eq
                                        : Icons.person_outline,
                                    color: call.speaking(peer)
                                        ? colors.primary
                                        : null,
                                  ),
                                  title: Text(
                                    call.nameOf(peer),
                                    overflow: TextOverflow.ellipsis,
                                  ),
                                  subtitle: Text(
                                    call.via(peer) != null
                                        ? '经 ${call.nameOf(call.via(peer)!)} 转发'
                                        : call.online(peer)
                                        ? '直连'
                                        : '连接中',
                                  ),
                                  trailing: call.latency(peer) > 0
                                      ? Text('${call.latency(peer)} ms')
                                      : null,
                                ),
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
