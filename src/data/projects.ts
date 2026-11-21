// Project data configuration file
// Used to manage data for the project display page

export interface Project {
	id: string;
	title: string;
	description: string;
	image: string;
	category: "scm" | "mobile" | "other";
	techStack: string[];
	status: "completed" | "in-progress" | "planned";
	liveDemo?: string;
	sourceCode?: string;
	downloadUrl?: string;
	startDate: string;
	endDate?: string;
	featured?: boolean;
	tags?: string[];
	visitUrl?: string; // 外部项目链接
	internalPage?: string; // 站内介绍页（优先于 visitUrl）
	showInCategory?: boolean; // 是否出现在页面下方的分类列表里（默认 true）
}

export const projectsData: Project[] = [
	{
		id: "server-core-manager",
		title: "Server Core Manager",
		description:
			"让带图形界面的程序在 Windows Server Core 上真正跑起来。补齐官方图形组件、装常用工具与语言运行时、部署数据库、添加程序并排障，全部一键完成，工具自己也是图形界面。27 个页面、151 个功能动作、21 个系统工具入口。",
		image: "",
		category: "scm",
		techStack: [
			"PowerShell",
			"WinForms",
			"DISM",
			"WinRM",
			"Windows Admin Center",
		],
		status: "completed",
		sourceCode: "https://github.com/OrangeArtc0915/Server-core-manager",
		downloadUrl:
			"https://gitee.com/orangearc655743/server-core-manager/releases",
		startDate: "2026-09-01",
		endDate: "2026-09-19",
		featured: true,
		showInCategory: false,
		tags: ["Windows Server", "Server Core", "开源", "GPL-3.0"],
	},
	{
		id: "craftdock",
		title: "CraftDock",
		description:
			"终端里的 Minecraft 服务端管理器：实例启停、镜像下载、模组/插件一键安装、Java 运行时、备份与内网穿透，全部在 cmd / PowerShell 中完成，单文件 exe 开箱即用。",
		image: "",
		category: "scm",
		techStack: ["Node.js", "TypeScript", "blessed", "Node.js SEA"],
		status: "completed",
		sourceCode:
			"https://github.com/OrangeArtc0915/Server-core-manager/tree/tool/craftdock",
		downloadUrl:
			"https://github.com/OrangeArtc0915/Server-core-manager/releases/tag/craftdock-v1.0.0",
		internalPage: "/projects/craftdock/",
		startDate: "2026-10-01",
		endDate: "2026-10-25",
		featured: false,
		tags: ["Minecraft", "TUI", "Windows Server Core", "GPL-3.0"],
	},
	{
		id: "scterm",
		title: "scterm",
		description:
			"为 Windows Server Core 打造的终端多路复用工具：在原生 conhost 上实现标签页、窗格分屏、布局模板与会话恢复，内置 64 套配色、回看搜索、Quake 热键、标记模式与矩形选择；零第三方依赖、单文件 exe，默认直接托管 PowerShell（缺失时回退 Windows PowerShell 5.1），也可切回自研 cmd 风格 shell。",
		image: "",
		category: "scm",
		techStack: ["Rust", "Win32 API", "ConPTY", "VT", "PowerShell"],
		status: "in-progress",
		sourceCode:
			"https://github.com/OrangeArtc0915/Server-core-manager/tree/tool/scterm",
		downloadUrl:
			"https://github.com/OrangeArtc0915/Server-core-manager/releases/tag/scterm-v0.1.0",
		internalPage: "/projects/scterm/",
		startDate: "2026-10-31",
		featured: false,
		tags: ["Windows Server Core", "终端", "TUI", "Rust", "GPL-3.0"],
	},
	{
		id: "scm-top",
		title: "scm-top",
		description:
			"零依赖的终端监控：只用系统自带的 Get-Counter 与 CIM，显示每核心 CPU、内存、磁盘与占内存最多的进程，离线可用；一个 PowerShell 脚本加一个启动器，复制到 Server Core 上双击即可。",
		image: "",
		category: "scm",
		techStack: ["PowerShell 5.1", "Get-Counter", "CIM"],
		status: "completed",
		sourceCode:
			"https://github.com/OrangeArtc0915/Server-core-manager/tree/tool/tuimonitor",
		downloadUrl:
			"https://github.com/OrangeArtc0915/Server-core-manager/releases/tag/scm-top-v0.1.0",
		internalPage: "/projects/scm-top/",
		startDate: "2026-10-01",
		endDate: "2026-11-01",
		featured: false,
		tags: ["Windows Server Core", "监控", "TUI", "PowerShell", "GPL-3.0"],
	},
	{
		id: "textm",
		title: "Textm",
		description:
			"Windows Server Core 可用的终端 / 图形双模式编辑器：单文件 exe，多光标、26 种语言高亮、工程搜索、Word / Excel、Git、LSP、调试、插件与远程开发，除插件引擎外不引入第三方依赖。",
		image: "",
		category: "scm",
		techStack: ["Rust", "Win32 API", "LSP", "DAP", "Boa JS"],
		status: "completed",
		sourceCode:
			"https://github.com/OrangeArtc0915/Server-core-manager/tree/tool/textm",
		downloadUrl:
			"https://github.com/OrangeArtc0915/Server-core-manager/releases/tag/textm-v2.0.0",
		internalPage: "/projects/textm/",
		startDate: "2026-10-01",
		endDate: "2026-11-21",
		featured: false,
		tags: ["Windows Server Core", "编辑器", "TUI", "Rust", "GPL-3.0"],
	},
];

// Get project statistics
export const getProjectStats = () => {
	const total = projectsData.length;
	const completed = projectsData.filter((p) => p.status === "completed").length;
	const inProgress = projectsData.filter(
		(p) => p.status === "in-progress",
	).length;
	const planned = projectsData.filter((p) => p.status === "planned").length;

	return {
		total,
		byStatus: {
			completed,
			inProgress,
			planned,
		},
	};
};

// Get projects by category
export const getProjectsByCategory = (category?: string) => {
	const list = projectsData.filter((p) => p.showInCategory !== false);
	if (!category || category === "all") {
		return list;
	}
	return list.filter((p) => p.category === category);
};

// Get featured projects
export const getFeaturedProjects = () => {
	return projectsData.filter((p) => p.featured);
};

// Get all tech stacks
export const getAllTechStack = () => {
	const techSet = new Set<string>();
	projectsData.forEach((project) => {
		project.techStack.forEach((tech) => {
			techSet.add(tech);
		});
	});
	return Array.from(techSet).sort();
};
