import { useState } from 'react';

import { CopyBox } from '@/components/copy-box';
import { Icon } from '@/components/icon';
import { Button } from '@/components/ui/button';
import { SidePanel } from '@/components/ui/side-panel';
import { ARCHIVES, type Choice, commandOf, downloadFiles } from '@/lib/files';
import { formatBytes } from '@/lib/format';
import type { Problem } from '@/lib/request';

type Props = { app: string; backup: number; choices: Choice[]; onClear: () => void };

/** What to do with the files and folders that are chosen. */
export function ChoiceBar({ app, backup, choices, onClear }: Props) {
    const [isRestoring, setIsRestoring] = useState(false);
    const [answer, setAnswer] = useState<string>();
    // Nobody has counted what is in a folder.
    const size = choices.some((choice) => choice.size === undefined)
        ? undefined
        : choices.reduce((sum, choice) => sum + (choice.size ?? 0), 0);

    const save = (format: 'zip' | 'tar') => {
        setAnswer(undefined);
        // With many single files the vault needs a while before it sends the first one.
        downloadFiles(app, backup, format, choices).then(
            () => setAnswer('The server prepares it, and the download begins by itself.'),
            (error: Problem) => setAnswer(error.message),
        );
    };

    return (
        <div className="sticky bottom-2 flex flex-wrap items-center gap-2 rounded bg-ink py-2.5 pr-2.5 pl-4 text-page max-lg:bottom-[54px]">
            <p role="status" className="min-w-32 flex-1 font-bold">
                {choices.length} chosen{size !== undefined && `, ${formatBytes(size)}`}
                {answer !== undefined && <span className="block text-sm">{answer}</span>}
            </p>
            <Button variant="bare" onClick={onClear}>
                Clear
            </Button>
            {app !== ARCHIVES && (
                <Button variant="bare" onClick={() => setIsRestoring(true)}>
                    Restore
                </Button>
            )}
            <Button variant="bare" onClick={() => save('tar')}>
                TAR
            </Button>
            <Button variant="primary" onClick={() => save('zip')}>
                <Icon name="download" />
                Download
            </Button>
            {isRestoring && (
                <SidePanel title="Restore on a machine" onClose={() => setIsRestoring(false)}>
                    <p>
                        Run this on a machine of this app. It copies what you chose into a new folder called back, and
                        changes nothing else.
                    </p>
                    <CopyBox text={commandOf(app, backup, choices)} />
                </SidePanel>
            )}
        </div>
    );
}
