-- 0055_workspace_components.sql - MOD-117 milestone 2 (plan D3, D4). Forward-only (R-STO-5).
--
-- A workspace's components: the services it runs beside its projects (a Postgres, a Redis,
-- floci's clouds), each made from a component_kind (0054), and each member project's exception
-- to one of them.
--
-- component: one row per component. project_id NULL is the workspace's (every member project
-- uses it unless component_use says otherwise); a project id is one member project's alone. name
-- is unique in the workspace (one compose file) and names its compose services. kind_id is the
-- kind it was made from: ON DELETE RESTRICT, so a kind in use cannot be deleted (Postgres 18
-- answers 23001). spec and spec_format are a copy of the kind's taken when the component was
-- added (plan D2), so a catalogue update or a kind edit never changes a component; a row a newer
-- htui wrote is read with its unknown fields dropped. version is a docker tag word; containers
-- the chosen container keys in spec order; services the chosen services (empty without a
-- services spec); ports a JSON array of {container, port, host}, one per port of each chosen
-- container. fk_component_member (MATCH SIMPLE: a NULL project_id skips it) holds a project-only
-- row to a member project, and cascades when the project leaves the workspace.
--
-- component_use: the exceptions only. mode 'own' is the project's own instance on its own ports,
-- with the instance word its services carry (frozen when the use became own, plan D7); 'none' is
-- not used. No row is the workspace's instance, so a project added later uses the workspace's
-- components. Both foreign keys are composite, so a use belongs to a component of the same
-- workspace and to a member project, and a workspace delete, a project delete or an unlink
-- (remove_workspace_project) drops the rows they strand.
--
-- Not mirrored, like component_kind (0054): the components sub-tab and the wizard read them
-- online only. MIRRORED_TABLES is unchanged and there is no cache migration;
-- cache_meta.schema_version moves to 55 through PgStore::schema_version(), so each box rebuilds
-- its mirror once on first start. A headless worker never migrates: migrate from a TUI first.

CREATE TABLE component (
    id           UUID PRIMARY KEY,
    workspace_id UUID NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    project_id   UUID,
    name         TEXT NOT NULL,
    kind_id      UUID NOT NULL REFERENCES component_kind(id) ON DELETE RESTRICT,
    spec         JSONB NOT NULL,
    spec_format  SMALLINT NOT NULL,
    version      TEXT NOT NULL,
    containers   TEXT[] NOT NULL,
    services     TEXT[] NOT NULL DEFAULT '{}',
    ports        JSONB NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT uq_component_name          UNIQUE (workspace_id, name),
    CONSTRAINT uq_component_id_workspace  UNIQUE (id, workspace_id),
    CONSTRAINT fk_component_member        FOREIGN KEY (workspace_id, project_id)
        REFERENCES workspace_project(workspace_id, project_id) ON DELETE CASCADE,
    CONSTRAINT chk_component_name         CHECK (name ~ '^[a-z][a-z0-9-]{0,23}$'),
    CONSTRAINT chk_component_spec         CHECK (jsonb_typeof(spec) = 'object'),
    CONSTRAINT chk_component_format       CHECK (spec_format >= 1),
    CONSTRAINT chk_component_version      CHECK (version ~ '^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$'),
    CONSTRAINT chk_component_containers   CHECK (cardinality(containers) >= 1),
    CONSTRAINT chk_component_ports        CHECK (jsonb_typeof(ports) = 'array')
);

CREATE INDEX idx_component_kind ON component(kind_id);
CREATE INDEX idx_component_member ON component(workspace_id, project_id);

CREATE TABLE component_use (
    component_id UUID NOT NULL,
    workspace_id UUID NOT NULL,
    project_id   UUID NOT NULL,
    mode         TEXT NOT NULL,
    ports        JSONB,
    instance     TEXT,
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (component_id, project_id),
    CONSTRAINT fk_component_use_component FOREIGN KEY (component_id, workspace_id)
        REFERENCES component(id, workspace_id) ON DELETE CASCADE,
    CONSTRAINT fk_component_use_member    FOREIGN KEY (workspace_id, project_id)
        REFERENCES workspace_project(workspace_id, project_id) ON DELETE CASCADE,
    CONSTRAINT chk_component_use_mode     CHECK (mode IN ('own', 'none')),
    CONSTRAINT chk_component_use_ports    CHECK ((mode = 'own') = (ports IS NOT NULL)),
    CONSTRAINT chk_component_use_instance CHECK ((mode = 'own') = (instance IS NOT NULL)),
    CONSTRAINT chk_component_use_instance_word CHECK (instance ~ '^[a-z0-9-]{1,16}$')
);

CREATE INDEX idx_component_use_member ON component_use(workspace_id, project_id);
