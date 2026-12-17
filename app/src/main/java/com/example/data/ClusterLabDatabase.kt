package com.example.data

import android.content.Context
import androidx.room.Database
import androidx.room.Room
import androidx.room.RoomDatabase
import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase

@Database(
    entities = [
        ChatSessionEntity::class,
        ChatMessageEntity::class,
        SavedPeerEntity::class
    ],
    version = 3,
    exportSchema = true
)
abstract class ClusterLabDatabase : RoomDatabase() {
    abstract fun silicaChatDao(): SilicaChatDao
    abstract fun savedPeerDao(): SavedPeerDao

    companion object {
        @Volatile
        private var INSTANCE: ClusterLabDatabase? = null

        val MIGRATION_2_3 = object : Migration(2, 3) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("DROP TABLE IF EXISTS saved_datasets")
            }
        }

        fun getInstance(context: Context): ClusterLabDatabase {
            return INSTANCE ?: synchronized(this) {
                val instance = Room.databaseBuilder(
                    context.applicationContext,
                    ClusterLabDatabase::class.java,
                    "clusterlab_studio.db"
                ).addMigrations(MIGRATION_2_3).build()
                INSTANCE = instance
                instance
            }
        }
    }
}
