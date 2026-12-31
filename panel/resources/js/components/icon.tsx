const PATHS = {
    shelf: 'M4 4h4v16H4zM10 7h4v13h-4zM16 5l4-1 1 16h-5z',
    machine: 'M4 4h16v7H4zM4 13h16v7H4zM8 7.500h.01M8 16.500h.01',
    activity: 'M3 12h4l3 8 4-16 3 8h4',
    settings:
        'M12 15a3 3 0 100-6 3 3 0 000 6zM12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.600l2.2 2.200M16.2 16.200l2.2 2.200M5.6 18.400l2.2-2.200M16.2 7.800l2.2-2.2',
    admin: 'M6 11h12v9H6zM8 11V8a4 4 0 018 0v3',
    leave: 'M10 4H5v16h5M9 12h11M16 8l4 4-4 4',
    record: 'M7 4l12 8-12 8z',
    pin: 'M8 3h8l-1 7 3 3v2H6v-2l3-3zM12 15v6',
    trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13',
    undo: 'M4 9h10a6 6 0 010 12H8M4 9l5-5M4 9l5 5',
    close: 'M6 6l12 12M18 6L6 18',
    archive: 'M3 4h18v5H3zM5 9v11h14V9M10 13h4',
    folder: 'M3 6h6l2 2h10v11H3z',
    file: 'M6 3h8l4 4v14H6zM14 3v4h4',
    picture: 'M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4M15 9h.01',
    download: 'M12 4v11M7 11l5 5 5-5M4 20h16',
    copy: 'M9 9h11v11H9zM5 15H4V4h11v1',
};

export type IconName = keyof typeof PATHS;

export function Icon({ name }: { name: IconName }) {
    return (
        <svg
            className="size-[18px] shrink-0"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
        >
            <path d={PATHS[name]} />
        </svg>
    );
}
