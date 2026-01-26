// This is a stub file that provides basic type definitions.
// When protoc is available, this file will be regenerated with full definitions.
//
// To regenerate, install protoc and run: cargo build -p ecsdb-proto

use prost::Message;

/// Unique identifier for an entity, stored as a UUID in bytes format.
#[derive(Clone, PartialEq, Message)]
pub struct EntityId {
    #[prost(bytes = "vec", tag = "1")]
    pub value: Vec<u8>,
}

/// Error response returned by the server.
#[derive(Clone, PartialEq, Message)]
pub struct Error {
    #[prost(string, tag = "1")]
    pub code: String,
    #[prost(string, tag = "2")]
    pub message: String,
}

/// Metadata attached to entities and edges.
#[derive(Clone, PartialEq, Message)]
pub struct Metadata {
    #[prost(message, optional, tag = "1")]
    pub created_at: Option<prost_types::Timestamp>,
    #[prost(message, optional, tag = "2")]
    pub updated_at: Option<prost_types::Timestamp>,
    #[prost(uint64, tag = "3")]
    pub version: u64,
}

/// An entity in the ECS data model.
#[derive(Clone, PartialEq, Message)]
pub struct Entity {
    #[prost(message, optional, tag = "1")]
    pub id: Option<EntityId>,
    #[prost(map = "string, message", tag = "2")]
    pub components: std::collections::HashMap<String, prost_types::Value>,
    #[prost(message, optional, tag = "3")]
    pub metadata: Option<Metadata>,
}

/// A directed edge between two entities.
#[derive(Clone, PartialEq, Message)]
pub struct Edge {
    #[prost(message, optional, tag = "1")]
    pub parent_id: Option<EntityId>,
    #[prost(message, optional, tag = "2")]
    pub child_id: Option<EntityId>,
    #[prost(string, tag = "3")]
    pub label: String,
    #[prost(message, optional, tag = "4")]
    pub metadata: Option<Metadata>,
}

/// Request to create a new entity.
#[derive(Clone, PartialEq, Message)]
pub struct CreateEntityRequest {
    #[prost(map = "string, message", tag = "1")]
    pub components: std::collections::HashMap<String, prost_types::Value>,
}

/// Response containing the created entity.
#[derive(Clone, PartialEq, Message)]
pub struct CreateEntityResponse {
    #[prost(message, optional, tag = "1")]
    pub entity: Option<Entity>,
}

/// Request to get an entity by ID.
#[derive(Clone, PartialEq, Message)]
pub struct GetEntityRequest {
    #[prost(message, optional, tag = "1")]
    pub id: Option<EntityId>,
}

/// Response containing the requested entity.
#[derive(Clone, PartialEq, Message)]
pub struct GetEntityResponse {
    #[prost(message, optional, tag = "1")]
    pub entity: Option<Entity>,
}

/// Request to update an entity's components.
#[derive(Clone, PartialEq, Message)]
pub struct UpdateEntityRequest {
    #[prost(message, optional, tag = "1")]
    pub id: Option<EntityId>,
    #[prost(map = "string, message", tag = "2")]
    pub components: std::collections::HashMap<String, prost_types::Value>,
    #[prost(uint64, tag = "3")]
    pub expected_version: u64,
}

/// Response containing the updated entity.
#[derive(Clone, PartialEq, Message)]
pub struct UpdateEntityResponse {
    #[prost(message, optional, tag = "1")]
    pub entity: Option<Entity>,
}

/// Request to delete an entity.
#[derive(Clone, PartialEq, Message)]
pub struct DeleteEntityRequest {
    #[prost(message, optional, tag = "1")]
    pub id: Option<EntityId>,
}

/// Response for entity deletion.
#[derive(Clone, PartialEq, Message)]
pub struct DeleteEntityResponse {
    #[prost(bool, tag = "1")]
    pub deleted: bool,
}

/// Request to create an edge between entities.
#[derive(Clone, PartialEq, Message)]
pub struct CreateEdgeRequest {
    #[prost(message, optional, tag = "1")]
    pub parent_id: Option<EntityId>,
    #[prost(message, optional, tag = "2")]
    pub child_id: Option<EntityId>,
    #[prost(string, tag = "3")]
    pub label: String,
}

/// Response containing the created edge.
#[derive(Clone, PartialEq, Message)]
pub struct CreateEdgeResponse {
    #[prost(message, optional, tag = "1")]
    pub edge: Option<Edge>,
}

/// Request to delete an edge.
#[derive(Clone, PartialEq, Message)]
pub struct DeleteEdgeRequest {
    #[prost(message, optional, tag = "1")]
    pub parent_id: Option<EntityId>,
    #[prost(message, optional, tag = "2")]
    pub child_id: Option<EntityId>,
}

/// Response for edge deletion.
#[derive(Clone, PartialEq, Message)]
pub struct DeleteEdgeResponse {
    #[prost(bool, tag = "1")]
    pub deleted: bool,
}

/// Filter for entities that have a specific component type.
#[derive(Clone, PartialEq, Message)]
pub struct ComponentFilter {
    #[prost(string, tag = "1")]
    pub component_type: String,
}

/// Comparison operators for predicates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, prost::Enumeration)]
#[repr(i32)]
pub enum Operator {
    Unspecified = 0,
    Equal = 1,
    NotEqual = 2,
    LessThan = 3,
    LessThanOrEqual = 4,
    GreaterThan = 5,
    GreaterThanOrEqual = 6,
    Contains = 7,
    StartsWith = 8,
    In = 9,
}

/// A predicate for filtering entities by property values.
#[derive(Clone, PartialEq, Message)]
pub struct Predicate {
    #[prost(string, tag = "1")]
    pub component_type: String,
    #[prost(string, tag = "2")]
    pub property_path: String,
    #[prost(enumeration = "Operator", tag = "3")]
    pub operator: i32,
    #[prost(message, optional, tag = "4")]
    pub value: Option<prost_types::Value>,
}

/// Sort direction for ordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, prost::Enumeration)]
#[repr(i32)]
pub enum SortDirection {
    Unspecified = 0,
    Ascending = 1,
    Descending = 2,
}

/// Ordering specification for query results.
#[derive(Clone, PartialEq, Message)]
pub struct OrderBy {
    #[prost(string, tag = "1")]
    pub component_type: String,
    #[prost(string, tag = "2")]
    pub property_path: String,
    #[prost(enumeration = "SortDirection", tag = "3")]
    pub direction: i32,
}

/// A query to find entities matching certain criteria.
#[derive(Clone, PartialEq, Message)]
pub struct Query {
    #[prost(message, repeated, tag = "1")]
    pub component_filters: Vec<ComponentFilter>,
    #[prost(message, repeated, tag = "2")]
    pub predicates: Vec<Predicate>,
    #[prost(uint32, tag = "3")]
    pub limit: u32,
    #[prost(uint32, tag = "4")]
    pub offset: u32,
    #[prost(message, repeated, tag = "5")]
    pub order_by: Vec<OrderBy>,
}

/// Request to execute a query.
#[derive(Clone, PartialEq, Message)]
pub struct QueryRequest {
    #[prost(message, optional, tag = "1")]
    pub query: Option<Query>,
}

/// Response containing query results.
#[derive(Clone, PartialEq, Message)]
pub struct QueryResponse {
    #[prost(message, repeated, tag = "1")]
    pub entities: Vec<Entity>,
    #[prost(uint64, tag = "2")]
    pub total_count: u64,
}

/// Request to get children of an entity.
#[derive(Clone, PartialEq, Message)]
pub struct GetChildrenRequest {
    #[prost(message, optional, tag = "1")]
    pub parent_id: Option<EntityId>,
    #[prost(string, tag = "2")]
    pub label: String,
    #[prost(uint32, tag = "3")]
    pub limit: u32,
    #[prost(uint32, tag = "4")]
    pub offset: u32,
}

/// Response containing child entities.
#[derive(Clone, PartialEq, Message)]
pub struct GetChildrenResponse {
    #[prost(message, repeated, tag = "1")]
    pub children: Vec<Entity>,
    #[prost(uint64, tag = "2")]
    pub total_count: u64,
}

/// Request to get parents of an entity.
#[derive(Clone, PartialEq, Message)]
pub struct GetParentsRequest {
    #[prost(message, optional, tag = "1")]
    pub child_id: Option<EntityId>,
    #[prost(string, tag = "2")]
    pub label: String,
    #[prost(uint32, tag = "3")]
    pub limit: u32,
    #[prost(uint32, tag = "4")]
    pub offset: u32,
}

/// Response containing parent entities.
#[derive(Clone, PartialEq, Message)]
pub struct GetParentsResponse {
    #[prost(message, repeated, tag = "1")]
    pub parents: Vec<Entity>,
    #[prost(uint64, tag = "2")]
    pub total_count: u64,
}

/// Generated client implementations.
pub mod ecs_db_client {
    /// ECSdb gRPC client stub.
    ///
    /// This is a placeholder. Install protoc to generate the full client.
    #[derive(Debug, Clone)]
    pub struct EcsDbClient<T> {
        #[allow(dead_code)]
        inner: T,
    }

    impl<T> EcsDbClient<T> {
        pub fn new(inner: T) -> Self {
            Self { inner }
        }
    }
}

/// Generated server implementations.
pub mod ecs_db_server {
    use super::*;

    /// ECSdb gRPC service trait.
    ///
    /// This is a placeholder. Install protoc to generate the full service.
    #[tonic::async_trait]
    pub trait EcsDb: Send + Sync + 'static {
        async fn create_entity(
            &self,
            request: tonic::Request<CreateEntityRequest>,
        ) -> std::result::Result<tonic::Response<CreateEntityResponse>, tonic::Status>;

        async fn get_entity(
            &self,
            request: tonic::Request<GetEntityRequest>,
        ) -> std::result::Result<tonic::Response<GetEntityResponse>, tonic::Status>;

        async fn update_entity(
            &self,
            request: tonic::Request<UpdateEntityRequest>,
        ) -> std::result::Result<tonic::Response<UpdateEntityResponse>, tonic::Status>;

        async fn delete_entity(
            &self,
            request: tonic::Request<DeleteEntityRequest>,
        ) -> std::result::Result<tonic::Response<DeleteEntityResponse>, tonic::Status>;

        async fn create_edge(
            &self,
            request: tonic::Request<CreateEdgeRequest>,
        ) -> std::result::Result<tonic::Response<CreateEdgeResponse>, tonic::Status>;

        async fn delete_edge(
            &self,
            request: tonic::Request<DeleteEdgeRequest>,
        ) -> std::result::Result<tonic::Response<DeleteEdgeResponse>, tonic::Status>;

        async fn query(
            &self,
            request: tonic::Request<QueryRequest>,
        ) -> std::result::Result<tonic::Response<QueryResponse>, tonic::Status>;

        async fn get_children(
            &self,
            request: tonic::Request<GetChildrenRequest>,
        ) -> std::result::Result<tonic::Response<GetChildrenResponse>, tonic::Status>;

        async fn get_parents(
            &self,
            request: tonic::Request<GetParentsRequest>,
        ) -> std::result::Result<tonic::Response<GetParentsResponse>, tonic::Status>;
    }

    /// ECSdb gRPC server stub.
    #[derive(Debug)]
    pub struct EcsDbServer<T: EcsDb> {
        #[allow(dead_code)]
        inner: std::sync::Arc<T>,
    }

    impl<T: EcsDb> EcsDbServer<T> {
        pub fn new(inner: T) -> Self {
            Self {
                inner: std::sync::Arc::new(inner),
            }
        }
    }
}
