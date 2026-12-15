package sink

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"sync"
	"time"

	"github.com/apache/arrow-go/v18/arrow"
	"github.com/apache/arrow-go/v18/arrow/memory"

	"github.com/spiraldb/o11y.spiral.build/collector/projection"
)

// Options bound the caches. Zero values take the defaults.
type Options struct {
	Connect Connector
	// MaxClients bounds the credentials with a cached Client, least recently used first out.
	MaxClients int
	// ClientIdle drops a credential's Client, and any token it exchanged, after this long unused.
	ClientIdle time.Duration
	// TableTTL is how long a resolved Table version and schema serve writes. A schema change,
	// such as a new resource column, takes effect within it.
	TableTTL time.Duration
	// IdleWriters bounds the idle segment writers kept per credential and Table.
	IdleWriters int
	Allocator   memory.Allocator
	Now         func() time.Time
}

// Writers holds per-credential Clients, resolved Tables and idle segment writers. Every cache
// is keyed by a hash of the whole credential, so a request reuses only what its own token made.
type Writers struct {
	opts    Options
	mu      sync.Mutex
	clients map[string]*clientEntry
}

type clientEntry struct {
	client   Client
	lastUsed time.Time
	mu       sync.Mutex
	tables   map[Destination]*tableEntry
}

type tableEntry struct {
	version    TableVersion
	schema     *arrow.Schema
	resolvedAt time.Time
	idle       []Writer
}

// NewWriters returns an empty cache over opts.Connect.
func NewWriters(opts Options) *Writers {
	if opts.MaxClients == 0 {
		opts.MaxClients = 1024
	}
	if opts.ClientIdle == 0 {
		opts.ClientIdle = time.Hour
	}
	if opts.TableTTL == 0 {
		opts.TableTTL = time.Minute
	}
	if opts.IdleWriters == 0 {
		opts.IdleWriters = 4
	}
	if opts.Allocator == nil {
		opts.Allocator = memory.DefaultAllocator
	}
	if opts.Now == nil {
		opts.Now = time.Now
	}
	return &Writers{opts: opts, clients: map[string]*clientEntry{}}
}

func credentialKey(cred Credential) string {
	sum := sha256.New()
	for _, part := range []string{string(rune('0' + cred.Mode)), cred.WorkloadID, cred.Token} {
		sum.Write([]byte{byte(len(part) >> 24), byte(len(part) >> 16), byte(len(part) >> 8), byte(len(part))})
		sum.Write([]byte(part))
	}
	return hex.EncodeToString(sum.Sum(nil))
}

func (w *Writers) client(cred Credential) (*clientEntry, error) {
	key := credentialKey(cred)
	now := w.opts.Now()
	w.mu.Lock()
	defer w.mu.Unlock()
	if entry, ok := w.clients[key]; ok && now.Sub(entry.lastUsed) < w.opts.ClientIdle {
		entry.lastUsed = now
		return entry, nil
	}
	client, err := w.opts.Connect(cred)
	if err != nil {
		return nil, err
	}
	for k, entry := range w.clients {
		if now.Sub(entry.lastUsed) >= w.opts.ClientIdle {
			delete(w.clients, k)
		}
	}
	for len(w.clients) >= w.opts.MaxClients {
		oldest := ""
		for k, entry := range w.clients {
			if oldest == "" || entry.lastUsed.Before(w.clients[oldest].lastUsed) {
				oldest = k
			}
		}
		delete(w.clients, oldest)
	}
	entry := &clientEntry{client: client, lastUsed: now, tables: map[Destination]*tableEntry{}}
	w.clients[key] = entry
	return entry, nil
}

// table returns the destination's current version and schema, resolving them when absent or
// older than TableTTL.
func (w *Writers) table(ctx context.Context, entry *clientEntry, dest Destination) (*tableEntry, error) {
	now := w.opts.Now()
	entry.mu.Lock()
	current := entry.tables[dest]
	fresh := current != nil && now.Sub(current.resolvedAt) < w.opts.TableTTL
	entry.mu.Unlock()
	if fresh {
		return current, nil
	}
	version, err := entry.client.ResolveTable(ctx, dest.Project, dest.Signal.Table())
	if err != nil {
		return nil, err
	}
	if current != nil && current.version == version {
		entry.mu.Lock()
		current.resolvedAt = now
		entry.mu.Unlock()
		return current, nil
	}
	schema, err := entry.client.TableSchema(ctx, version)
	if err != nil {
		return nil, err
	}
	resolved := &tableEntry{version: version, schema: schema, resolvedAt: now}
	entry.mu.Lock()
	entry.tables[dest] = resolved
	entry.mu.Unlock()
	return resolved, nil
}

func (w *Writers) write(ctx context.Context, cred Credential, dest Destination, project project) error {
	if err := validate(cred, dest); err != nil {
		return err
	}
	entry, err := w.client(cred)
	if err != nil {
		return Classify(err)
	}
	table, err := w.table(ctx, entry, dest)
	if err != nil {
		return Classify(err)
	}
	rows, err := project(w.opts.Allocator, table.schema, projection.Provenance{SinkID: dest.Project}, uint64(w.opts.Now().UnixNano()))
	if err != nil {
		return Classify(err)
	}
	if rows == nil {
		return nil
	}
	defer rows.Release()
	writer, err := w.takeWriter(ctx, entry, table)
	if err != nil {
		return Classify(err)
	}
	if err := writer.Write(ctx, rows); err != nil {
		// A failed writer would have to resend these exact bytes before anything else, so
		// it is abandoned and the sender retries instead. Its segment may be stored, so the
		// retry can duplicate rows: delivery is at least once. The Table is resolved again in
		// case its schema changed.
		entry.mu.Lock()
		if entry.tables[dest] == table {
			delete(entry.tables, dest)
		}
		entry.mu.Unlock()
		return Classify(err)
	}
	entry.mu.Lock()
	if entry.tables[dest] == table && len(table.idle) < w.opts.IdleWriters {
		table.idle = append(table.idle, writer)
	}
	entry.mu.Unlock()
	return nil
}

func (w *Writers) takeWriter(ctx context.Context, entry *clientEntry, table *tableEntry) (Writer, error) {
	entry.mu.Lock()
	if n := len(table.idle); n > 0 {
		writer := table.idle[n-1]
		table.idle = table.idle[:n-1]
		entry.mu.Unlock()
		return writer, nil
	}
	entry.mu.Unlock()
	return entry.client.IngestWriter(ctx, table.version)
}
