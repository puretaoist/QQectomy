import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'voice_session.dart';

Future<void> dialVoice(
  BuildContext context,
  VoiceSession session,
  String cid,
) async {
  final ok = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(cid.startsWith('grp:') ? '发起群语音？' : '发起语音通话？'),
      content: const Text('语音通过 WebRTC 直连，参与者可能看到你的 IP 地址。请保持应用在前台。'),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(ctx, false),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: () => Navigator.pop(ctx, true),
          child: const Text('呼叫'),
        ),
      ],
    ),
  );
  if (ok == true && context.mounted) await session.start(cid);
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
                child: Row(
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
              ),
            ),
          ),
        );
      },
    );
  }
}
